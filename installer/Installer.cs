using System;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.IO.Compression;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Threading;
using System.Windows.Forms;
using Microsoft.Win32;

[assembly: AssemblyTitle("allgetgpui Installer")]
[assembly: AssemblyDescription("Installer for allgetgpui — fast Rust + GPUI Windows package manager")]
[assembly: AssemblyProduct("allgetgpui")]
[assembly: AssemblyVersion("0.1.0.0")]
[assembly: AssemblyFileVersion("0.1.0.0")]

internal static class Program
{
    private const string AppName = "allgetgpui";
    private const string AppVersion = "0.1.0";
    private const string ExeName = "allgetgpui.exe";
    private const string RunRegKey = @"Software\Microsoft\Windows\CurrentVersion\Run";
    private const string UninstallRegKey = @"Software\Microsoft\Windows\CurrentVersion\Uninstall\allgetgpui";

    [STAThread]
    private static int Main(string[] args)
    {
        bool silent = false;
        foreach (string a in args)
        {
            string lower = a.ToLowerInvariant();
            if (lower == "/s" || lower == "--silent" || lower == "-s" || lower == "/quiet")
                silent = true;
        }

        if (silent)
        {
            try
            {
                PerformInstall(true, false, false, null);
                return 0;
            }
            catch (Exception ex)
            {
                Console.Error.WriteLine(ex.Message);
                return 1;
            }
        }

        Application.EnableVisualStyles();
        Application.SetCompatibleTextRenderingDefault(false);
        Application.Run(new InstallerForm());
        return 0;
    }

    internal static string GetInstallDir()
    {
        string localAppData = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
        return Path.Combine(localAppData, "Programs", AppName);
    }

    internal static void PerformInstall(bool desktopShortcut, bool autoStart, bool launchAfter, Action<int, string> onProgress)
    {
        string installDir = GetInstallDir();
        string targetExe = Path.Combine(installDir, ExeName);
        string uninstallCmd = Path.Combine(installDir, "uninstall.cmd");

        if (onProgress != null) onProgress(10, "Closing running instances...");
        StopRunningInstances();

        if (onProgress != null) onProgress(25, "Creating install folder...");
        Directory.CreateDirectory(installDir);

        if (onProgress != null) onProgress(45, "Extracting allgetgpui.exe...");
        ExtractEmbeddedPayload(targetExe);

        if (onProgress != null) onProgress(70, "Creating uninstall helper...");
        WriteUninstallScript(installDir, targetExe, uninstallCmd);

        if (onProgress != null) onProgress(80, "Creating shortcuts...");
        string startMenuDir = Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.StartMenu),
            "Programs"
        );
        CreateShortcut(Path.Combine(startMenuDir, AppName + ".lnk"), targetExe, installDir);

        if (desktopShortcut)
        {
            string desktopDir = Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory);
            CreateShortcut(Path.Combine(desktopDir, AppName + ".lnk"), targetExe, installDir);
        }

        if (onProgress != null) onProgress(90, "Registering application...");
        RegisterUninstallEntry(installDir, targetExe, uninstallCmd);

        if (autoStart)
        {
            using (RegistryKey key = Registry.CurrentUser.OpenSubKey(RunRegKey, true))
            {
                if (key != null)
                    key.SetValue(AppName, "\"" + targetExe + "\" --minimized");
            }
        }

        if (onProgress != null) onProgress(100, "Installed successfully!");

        if (launchAfter)
        {
            Process.Start(new ProcessStartInfo
            {
                FileName = targetExe,
                WorkingDirectory = installDir,
                UseShellExecute = true
            });
        }
    }

    private static void StopRunningInstances()
    {
        try
        {
            foreach (Process p in Process.GetProcessesByName(AppName))
            {
                try
                {
                    p.Kill();
                    p.WaitForExit(3000);
                }
                catch { }
            }
        }
        catch { }
    }

    private static void ExtractEmbeddedPayload(string targetExe)
    {
        Assembly asm = Assembly.GetExecutingAssembly();
        using (Stream raw = asm.GetManifestResourceStream("allgetgpui.exe.gz"))
        {
            if (raw == null)
                throw new InvalidOperationException("Embedded payload allgetgpui.exe.gz is missing.");

            string tmp = targetExe + ".tmp";
            using (GZipStream gz = new GZipStream(raw, CompressionMode.Decompress))
            using (FileStream fs = new FileStream(tmp, FileMode.Create, FileAccess.Write, FileShare.None))
            {
                gz.CopyTo(fs);
            }
            if (File.Exists(targetExe))
                File.Delete(targetExe);
            File.Move(tmp, targetExe);
        }
    }

    private static void WriteUninstallScript(string installDir, string targetExe, string uninstallCmd)
    {
        string startMenuLnk = Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.StartMenu),
            "Programs",
            AppName + ".lnk"
        );
        string desktopLnk = Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory),
            AppName + ".lnk"
        );

        string script = string.Join("\r\n", new[]
        {
            "@echo off",
            "taskkill /F /IM allgetgpui.exe >nul 2>&1",
            "reg delete \"HKCU\\" + RunRegKey + "\" /v " + AppName + " /f >nul 2>&1",
            "reg delete \"HKCU\\" + UninstallRegKey + "\" /f >nul 2>&1",
            "del /F /Q \"" + startMenuLnk + "\" >nul 2>&1",
            "del /F /Q \"" + desktopLnk + "\" >nul 2>&1",
            "del /F /Q \"" + targetExe + "\" >nul 2>&1",
            "start \"\" /b cmd /c \"ping -n 2 127.0.0.1 >nul & rmdir /S /Q \"" + installDir + "\"\""
        });
        File.WriteAllText(uninstallCmd, script);
    }

    private static void RegisterUninstallEntry(string installDir, string targetExe, string uninstallCmd)
    {
        long sizeKb = 0;
        try { sizeKb = new FileInfo(targetExe).Length / 1024; } catch { }

        using (RegistryKey key = Registry.CurrentUser.CreateSubKey(UninstallRegKey))
        {
            if (key == null) return;
            key.SetValue("DisplayName", AppName);
            key.SetValue("DisplayVersion", AppVersion);
            key.SetValue("Publisher", "ZaneYeet");
            key.SetValue("DisplayIcon", targetExe + ",0");
            key.SetValue("InstallLocation", installDir);
            key.SetValue("UninstallString", "cmd.exe /c \"" + uninstallCmd + "\"");
            key.SetValue("NoModify", 1, RegistryValueKind.DWord);
            key.SetValue("NoRepair", 1, RegistryValueKind.DWord);
            key.SetValue("EstimatedSize", (int)Math.Min(sizeKb, int.MaxValue), RegistryValueKind.DWord);
            key.SetValue("URLInfoAbout", "https://github.com/ZaneYeet/allgetgpui");
        }
    }

    private static void CreateShortcut(string shortcutPath, string targetPath, string workingDir)
    {
        Type shellType = Type.GetTypeFromProgID("WScript.Shell");
        if (shellType == null) return;
        object shell = Activator.CreateInstance(shellType);
        object shortcut = shellType.InvokeMember("CreateShortcut", BindingFlags.InvokeMethod, null, shell, new object[] { shortcutPath });
        Type scType = shortcut.GetType();
        scType.InvokeMember("TargetPath", BindingFlags.SetProperty, null, shortcut, new object[] { targetPath });
        scType.InvokeMember("WorkingDirectory", BindingFlags.SetProperty, null, shortcut, new object[] { workingDir });
        scType.InvokeMember("IconLocation", BindingFlags.SetProperty, null, shortcut, new object[] { targetPath + ",0" });
        scType.InvokeMember("Description", BindingFlags.SetProperty, null, shortcut, new object[] { "Fast Rust + GPUI Windows package manager" });
        scType.InvokeMember("Save", BindingFlags.InvokeMethod, null, shortcut, null);
        Marshal.FinalReleaseComObject(shortcut);
        Marshal.FinalReleaseComObject(shell);
    }

    private sealed class InstallerForm : Form
    {
        private readonly CheckBox _chkDesktop;
        private readonly CheckBox _chkAutostart;
        private readonly CheckBox _chkLaunch;
        private readonly ProgressBar _progress;
        private readonly Label _status;
        private readonly Button _btnInstall;

        public InstallerForm()
        {
            Text = "Install allgetgpui v" + AppVersion;
            FormBorderStyle = FormBorderStyle.FixedDialog;
            MaximizeBox = false;
            StartPosition = FormStartPosition.CenterScreen;
            ClientSize = new Size(440, 265);
            BackColor = Color.FromArgb(19, 20, 23);
            ForeColor = Color.FromArgb(240, 240, 242);
            Font = new Font("Segoe UI", 9.5f);

            try { Icon = Icon.ExtractAssociatedIcon(Application.ExecutablePath); } catch { }

            Label title = new Label
            {
                Text = "allgetgpui Setup",
                Font = new Font("Segoe UI Semibold", 15f),
                ForeColor = Color.FromArgb(245, 245, 247),
                Location = new Point(24, 18),
                AutoSize = true
            };
            Controls.Add(title);

            Label subtitle = new Label
            {
                Text = "Fast Rust + GPUI package manager (Winget, Scoop, Chocolatey)\r\nInstalls for your user to %LOCALAPPDATA%\\Programs\\allgetgpui",
                ForeColor = Color.FromArgb(165, 168, 178),
                Location = new Point(26, 52),
                Size = new Size(390, 38)
            };
            Controls.Add(subtitle);

            _chkDesktop = new CheckBox
            {
                Text = "Create Desktop shortcut",
                Checked = true,
                Location = new Point(28, 100),
                AutoSize = true,
                ForeColor = Color.FromArgb(228, 230, 235)
            };
            Controls.Add(_chkDesktop);

            _chkAutostart = new CheckBox
            {
                Text = "Start with Windows (minimized to tray)",
                Checked = false,
                Location = new Point(28, 126),
                AutoSize = true,
                ForeColor = Color.FromArgb(228, 230, 235)
            };
            Controls.Add(_chkAutostart);

            _chkLaunch = new CheckBox
            {
                Text = "Launch allgetgpui after installing",
                Checked = true,
                Location = new Point(28, 152),
                AutoSize = true,
                ForeColor = Color.FromArgb(228, 230, 235)
            };
            Controls.Add(_chkLaunch);

            _progress = new ProgressBar
            {
                Location = new Point(28, 186),
                Size = new Size(384, 12),
                Minimum = 0,
                Maximum = 100,
                Style = ProgressBarStyle.Continuous
            };
            Controls.Add(_progress);

            _status = new Label
            {
                Text = "Ready to install v" + AppVersion + " (no admin required).",
                ForeColor = Color.FromArgb(165, 168, 178),
                Location = new Point(28, 206),
                Size = new Size(265, 42)
            };
            Controls.Add(_status);

            _btnInstall = new Button
            {
                Text = "Install",
                Location = new Point(308, 212),
                Size = new Size(104, 34),
                FlatStyle = FlatStyle.Flat,
                BackColor = Color.FromArgb(217, 155, 88),
                ForeColor = Color.FromArgb(19, 20, 23),
                Font = new Font("Segoe UI Semibold", 9.5f),
                Cursor = Cursors.Hand
            };
            _btnInstall.FlatAppearance.BorderSize = 0;
            _btnInstall.Click += OnInstallClick;
            Controls.Add(_btnInstall);
        }

        private void OnInstallClick(object sender, EventArgs e)
        {
            bool desktop = _chkDesktop.Checked;
            bool autostart = _chkAutostart.Checked;
            bool launch = _chkLaunch.Checked;

            _btnInstall.Enabled = false;
            _chkDesktop.Enabled = false;
            _chkAutostart.Enabled = false;
            _chkLaunch.Enabled = false;

            Thread worker = new Thread(() =>
            {
                try
                {
                    PerformInstall(desktop, autostart, launch, (pct, msg) =>
                    {
                        BeginInvoke((Action)(() =>
                        {
                            _progress.Value = Math.Max(0, Math.Min(100, pct));
                            _status.Text = msg;
                        }));
                    });
                    BeginInvoke((Action)(() =>
                    {
                        _status.ForeColor = Color.FromArgb(110, 210, 145);
                        _btnInstall.Text = "Close";
                        _btnInstall.Enabled = true;
                        _btnInstall.Click -= OnInstallClick;
                        _btnInstall.Click += (s, ev) => Close();
                        if (launch) Close();
                    }));
                }
                catch (Exception ex)
                {
                    BeginInvoke((Action)(() =>
                    {
                        _status.ForeColor = Color.FromArgb(235, 110, 110);
                        _status.Text = "Failed: " + ex.Message;
                        _btnInstall.Enabled = true;
                    }));
                }
            });
            worker.IsBackground = true;
            worker.SetApartmentState(ApartmentState.STA);
            worker.Start();
        }
    }
}
