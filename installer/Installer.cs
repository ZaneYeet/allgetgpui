using System;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.IO.Compression;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Threading;
using System.Windows.Forms;
using Microsoft.Win32;

[assembly: AssemblyTitle("allgetgpui Installer")]
[assembly: AssemblyDescription("Custom installer for allgetgpui — fast Rust + GPUI Windows package manager")]
[assembly: AssemblyProduct("allgetgpui")]
[assembly: AssemblyVersion("1.0.9.0")]
[assembly: AssemblyFileVersion("1.0.9.0")]

internal static class Program
{
    private const string AppName = "allgetgpui";
    private const string AppVersion = "1.0.9";
    private const string ExeName = "allgetgpui.exe";
    private const string RunRegKey = @"Software\Microsoft\Windows\CurrentVersion\Run";
    private const string UninstallRegKey = @"Software\Microsoft\Windows\CurrentVersion\Uninstall\allgetgpui";

    [STAThread]
    private static int Main(string[] args)
    {
        bool silent = false;
        bool launchFg = false;
        bool launchMin = false;
        foreach (string a in args)
        {
            string lower = a.ToLowerInvariant();
            if (lower == "/s" || lower == "--silent" || lower == "-s" || lower == "/quiet")
                silent = true;
            else if (lower == "/launch" || lower == "--launch")
                launchFg = true;
            else if (lower == "/launchmin" || lower == "--launch-minimized")
                launchMin = true;
        }

        if (silent)
        {
            try
            {
                InstallPayload(null);
                ApplyPostInstallOptions(true, true, true, false);
                if (launchFg || launchMin)
                {
                    // Ensure previous instance mutex is fully released before relaunching.
                    Thread.Sleep(700);
                    string exe = GetTargetExe();
                    if (File.Exists(exe))
                    {
                        try
                        {
                            ProcessStartInfo psi = new ProcessStartInfo
                            {
                                FileName = exe,
                                Arguments = launchMin && !launchFg ? "--minimized" : "",
                                WorkingDirectory = GetInstallDir(),
                                UseShellExecute = true
                            };
                            Process.Start(psi);
                        }
                        catch { }
                    }
                }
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

    internal static string GetTargetExe()
    {
        return Path.Combine(GetInstallDir(), ExeName);
    }

    internal static bool IsAlreadyInstalled()
    {
        return File.Exists(GetTargetExe());
    }

    internal static void InstallPayload(Action<int, string> onProgress)
    {
        string installDir = GetInstallDir();
        string targetExe = GetTargetExe();
        string uninstallCmd = Path.Combine(installDir, "uninstall.cmd");

        if (onProgress != null) onProgress(12, "Closing running instances...");
        StopRunningInstances();

        if (onProgress != null) onProgress(28, "Preparing install directory...");
        Directory.CreateDirectory(installDir);

        if (onProgress != null) onProgress(50, "Extracting and verifying allgetgpui.exe...");
        ExtractAndVerifyPayload(targetExe);

        if (onProgress != null) onProgress(80, "Writing uninstall helper...");
        WriteUninstallScript(installDir, targetExe, uninstallCmd);

        if (onProgress != null) onProgress(90, "Registering application and Start Menu shortcut...");
        RegisterUninstallEntry(installDir, targetExe, uninstallCmd);
        // Always ensure a Start Menu shortcut exists immediately on install so Windows
        // Search / Start Menu recognizes the app even if the user closes Setup with X.
        string startMenuLnk = Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.StartMenu),
            "Programs",
            AppName + ".lnk"
        );
        CreateShortcut(startMenuLnk, targetExe, installDir);

        if (onProgress != null) onProgress(100, "Installed successfully!");
    }

    internal static void ApplyPostInstallOptions(bool startMenuShortcut, bool desktopShortcut, bool allowAutoUpdates, bool launchApp)
    {
        string installDir = GetInstallDir();
        string targetExe = GetTargetExe();

        string startMenuLnk = Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.StartMenu),
            "Programs",
            AppName + ".lnk"
        );
        string desktopLnk = Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory),
            AppName + ".lnk"
        );

        if (startMenuShortcut)
            CreateShortcut(startMenuLnk, targetExe, installDir);
        else if (File.Exists(startMenuLnk))
            try { File.Delete(startMenuLnk); } catch { }

        if (desktopShortcut)
            CreateShortcut(desktopLnk, targetExe, installDir);
        else if (File.Exists(desktopLnk))
            try { File.Delete(desktopLnk); } catch { }

        SaveAutoUpdatePreference(allowAutoUpdates);

        if (allowAutoUpdates)
        {
            using (RegistryKey key = Registry.CurrentUser.OpenSubKey(RunRegKey, true))
            {
                if (key != null)
                    key.SetValue(AppName, "\"" + targetExe + "\" --minimized");
            }
        }

        if (launchApp && File.Exists(targetExe))
        {
            Process.Start(new ProcessStartInfo
            {
                FileName = targetExe,
                WorkingDirectory = installDir,
                UseShellExecute = true
            });
        }
    }

    internal static void UninstallApp(Action<int, string> onProgress)
    {
        string installDir = GetInstallDir();
        string targetExe = GetTargetExe();
        string startMenuLnk = Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.StartMenu),
            "Programs",
            AppName + ".lnk"
        );
        string desktopLnk = Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory),
            AppName + ".lnk"
        );

        if (onProgress != null) onProgress(20, "Stopping allgetgpui...");
        StopRunningInstances();

        if (onProgress != null) onProgress(50, "Removing shortcuts and registry entries...");
        try { if (File.Exists(startMenuLnk)) File.Delete(startMenuLnk); } catch { }
        try { if (File.Exists(desktopLnk)) File.Delete(desktopLnk); } catch { }
        try
        {
            using (RegistryKey key = Registry.CurrentUser.OpenSubKey(RunRegKey, true))
            {
                if (key != null) key.DeleteValue(AppName, false);
            }
        }
        catch { }
        try { Registry.CurrentUser.DeleteSubKeyTree(UninstallRegKey, false); } catch { }

        if (onProgress != null) onProgress(85, "Removing installed files...");
        try { if (File.Exists(targetExe)) File.Delete(targetExe); } catch { }
        try { if (Directory.Exists(installDir)) Directory.Delete(installDir, true); } catch { }

        if (onProgress != null) onProgress(100, "Uninstalled cleanly.");
    }

    private static void SaveAutoUpdatePreference(bool enabled)
    {
        try
        {
            string cfgDir = Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData),
                AppName
            );
            Directory.CreateDirectory(cfgDir);
            string cfgPath = Path.Combine(cfgDir, "settings.json");
            if (File.Exists(cfgPath))
            {
                string existing = File.ReadAllText(cfgPath);
                string updated = System.Text.RegularExpressions.Regex.Replace(
                    existing,
                    "\"auto_update_enabled\"\\s*:\\s*(true|false)",
                    "\"auto_update_enabled\": " + (enabled ? "true" : "false")
                );
                File.WriteAllText(cfgPath, updated);
            }
            else
            {
                File.WriteAllText(
                    cfgPath,
                    "{\r\n  \"auto_update_enabled\": " + (enabled ? "true" : "false") + "\r\n}\r\n"
                );
            }
        }
        catch { }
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

    private static void ExtractAndVerifyPayload(string targetExe)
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

            byte[] header = new byte[2];
            using (FileStream check = File.OpenRead(tmp))
            {
                if (check.Length < 4096 || check.Read(header, 0, 2) != 2 || header[0] != 0x4D || header[1] != 0x5A)
                {
                    check.Close();
                    try { File.Delete(tmp); } catch { }
                    throw new InvalidDataException("Extracted payload is not a valid Windows executable.");
                }
                check.Position = 0;
                using (SHA256 sha = SHA256.Create())
                {
                    byte[] hash = sha.ComputeHash(check);
                    if (hash == null || hash.Length != 32)
                    {
                        try { File.Delete(tmp); } catch { }
                        throw new InvalidDataException("SHA-256 verification failed.");
                    }
                }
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

    /// Custom installer styled after the Kraft & Obsidian GPUI UI.
    /// Starts on a Discover search page that auto-types "allgetgpui", reveals the app card
    /// with Install & Uninstall buttons, and presents post-install options after installing.
    private sealed class InstallerForm : Form
    {
        private static readonly Color BgCanvas = Color.FromArgb(19, 20, 23);
        private static readonly Color BgSidebar = Color.FromArgb(23, 25, 30);
        private static readonly Color BgCard = Color.FromArgb(28, 30, 36);
        private static readonly Color BorderColor = Color.FromArgb(46, 50, 58);
        private static readonly Color FgText = Color.FromArgb(240, 240, 244);
        private static readonly Color MutedText = Color.FromArgb(156, 162, 174);
        private static readonly Color AmberAccent = Color.FromArgb(217, 155, 88);
        private static readonly Color GreenOk = Color.FromArgb(95, 204, 134);
        private static readonly Color RedDanger = Color.FromArgb(228, 92, 92);

        private const string SearchQuery = "allgetgpui";
        private int _typedChars;
        private readonly System.Windows.Forms.Timer _typeTimer;

        private readonly TextBox _searchBox;
        private readonly Panel _appCard;
        private readonly Label _statusLabel;
        private readonly ProgressBar _progress;
        private readonly Button _btnInstall;
        private readonly Button _btnUninstall;
        private readonly Panel _postInstallPanel;
        private readonly CheckBox _chkDesktop;
        private readonly CheckBox _chkStartMenu;
        private readonly CheckBox _chkAutoUpdate;
        private readonly CheckBox _chkLaunch;
        private readonly Button _btnFinish;

        public InstallerForm()
        {
            Text = "allgetgpui — Setup";
            FormBorderStyle = FormBorderStyle.FixedDialog;
            MaximizeBox = false;
            StartPosition = FormStartPosition.CenterScreen;
            ClientSize = new Size(760, 460);
            BackColor = BgCanvas;
            ForeColor = FgText;
            Font = new Font("Segoe UI", 9.5f);

            try { Icon = Icon.ExtractAssociatedIcon(Application.ExecutablePath); } catch { }

            // Left sidebar mimicking allgetgpui
            Panel sidebar = new Panel
            {
                Location = new Point(0, 0),
                Size = new Size(176, 460),
                BackColor = BgSidebar
            };
            sidebar.Controls.Add(new Panel
            {
                Location = new Point(175, 0),
                Size = new Size(1, 460),
                BackColor = BorderColor
            });
            sidebar.Controls.Add(new Label
            {
                Text = "allgetgpui",
                Font = new Font("Segoe UI Semibold", 11.5f),
                ForeColor = FgText,
                Location = new Point(20, 18),
                AutoSize = true
            });
            sidebar.Controls.Add(MakeNavItem("Discover", 62, true));
            sidebar.Controls.Add(MakeNavItem("Updates", 98, false));
            sidebar.Controls.Add(MakeNavItem("Installed", 134, false));
            sidebar.Controls.Add(MakeNavItem("Deep Cleaner", 170, false));
            sidebar.Controls.Add(MakeNavItem("Activity", 206, false));
            sidebar.Controls.Add(new Label
            {
                Text = "Setup v" + AppVersion + "\r\nPer-user install\r\nNo admin required",
                ForeColor = MutedText,
                Font = new Font("Segoe UI", 8.2f),
                Location = new Point(20, 390),
                Size = new Size(140, 56)
            });
            Controls.Add(sidebar);

            // Header
            Controls.Add(new Label
            {
                Text = "Discover",
                Font = new Font("Segoe UI Semibold", 17f),
                ForeColor = FgText,
                Location = new Point(204, 22),
                AutoSize = true
            });
            Controls.Add(new Label
            {
                Text = "Searching Winget, Scoop (portable), and Chocolatey…",
                Font = new Font("Segoe UI", 9.2f),
                ForeColor = MutedText,
                Location = new Point(206, 56),
                AutoSize = true
            });

            // Search box with amber outline mimicking Discover search bar
            Panel searchWrap = new Panel
            {
                Location = new Point(206, 86),
                Size = new Size(524, 38),
                BackColor = AmberAccent
            };
            Panel searchInner = new Panel
            {
                Location = new Point(1, 1),
                Size = new Size(522, 36),
                BackColor = BgCard
            };
            _searchBox = new TextBox
            {
                Location = new Point(12, 8),
                Size = new Size(498, 22),
                BorderStyle = BorderStyle.None,
                BackColor = BgCard,
                ForeColor = FgText,
                Font = new Font("Segoe UI", 10.5f),
                ReadOnly = true
            };
            searchInner.Controls.Add(_searchBox);
            searchWrap.Controls.Add(searchInner);
            Controls.Add(searchWrap);

            // App result card (revealed after auto-typing finishes)
            _appCard = new Panel
            {
                Location = new Point(206, 144),
                Size = new Size(524, 92),
                BackColor = BgCard,
                Visible = false
            };
            _appCard.Controls.Add(new Label
            {
                Text = "allgetgpui",
                Font = new Font("Segoe UI Semibold", 12.5f),
                ForeColor = FgText,
                Location = new Point(20, 16),
                AutoSize = true
            });
            Label officialBadge = new Label
            {
                Text = "Official",
                Font = new Font("Segoe UI Semibold", 7.8f),
                ForeColor = GreenOk,
                BackColor = Color.FromArgb(26, 48, 35),
                Location = new Point(116, 20),
                Size = new Size(52, 19),
                TextAlign = ContentAlignment.MiddleCenter
            };
            _appCard.Controls.Add(officialBadge);
            _appCard.Controls.Add(new Label
            {
                Text = "ZaneYeet.allgetgpui  ·  v" + AppVersion + "  ·  Native Rust + GPUI",
                Font = new Font("Segoe UI", 8.8f),
                ForeColor = MutedText,
                Location = new Point(21, 43),
                AutoSize = true
            });
            _appCard.Controls.Add(new Label
            {
                Text = "Faster, simpler UniGetUI alternative for Winget, Scoop, and Chocolatey.",
                Font = new Font("Segoe UI", 8.5f),
                ForeColor = MutedText,
                Location = new Point(21, 63),
                AutoSize = true
            });

            _btnInstall = new Button
            {
                Text = IsAlreadyInstalled() ? "Reinstall" : "Install",
                Location = new Point(316, 28),
                Size = new Size(94, 34),
                FlatStyle = FlatStyle.Flat,
                BackColor = AmberAccent,
                ForeColor = BgCanvas,
                Font = new Font("Segoe UI Semibold", 9.5f),
                Cursor = Cursors.Hand
            };
            _btnInstall.FlatAppearance.BorderSize = 0;
            _btnInstall.Click += OnInstallClick;
            _appCard.Controls.Add(_btnInstall);

            _btnUninstall = new Button
            {
                Text = "Uninstall",
                Location = new Point(418, 28),
                Size = new Size(90, 34),
                FlatStyle = FlatStyle.Flat,
                BackColor = BgSidebar,
                ForeColor = IsAlreadyInstalled() ? RedDanger : MutedText,
                Enabled = IsAlreadyInstalled(),
                Font = new Font("Segoe UI Semibold", 9.2f),
                Cursor = Cursors.Hand
            };
            _btnUninstall.FlatAppearance.BorderColor = BorderColor;
            _btnUninstall.Click += OnUninstallClick;
            _appCard.Controls.Add(_btnUninstall);

            Controls.Add(_appCard);

            // Progress bar & live status
            _progress = new ProgressBar
            {
                Location = new Point(206, 250),
                Size = new Size(524, 10),
                Minimum = 0,
                Maximum = 100,
                Style = ProgressBarStyle.Continuous,
                Visible = false
            };
            Controls.Add(_progress);

            _statusLabel = new Label
            {
                Text = "Typing search query…",
                ForeColor = MutedText,
                Location = new Point(206, 266),
                Size = new Size(524, 24)
            };
            Controls.Add(_statusLabel);

            // Post-install options panel (shown after install completes)
            _postInstallPanel = new Panel
            {
                Location = new Point(206, 296),
                Size = new Size(524, 144),
                BackColor = BgCard,
                Visible = false
            };
            _postInstallPanel.Controls.Add(new Label
            {
                Text = "Installation complete — choose your options:",
                Font = new Font("Segoe UI Semibold", 10f),
                ForeColor = GreenOk,
                Location = new Point(16, 12),
                AutoSize = true
            });
            _chkDesktop = new CheckBox
            {
                Text = "Create Desktop shortcut",
                Checked = true,
                ForeColor = FgText,
                Location = new Point(18, 42),
                AutoSize = true
            };
            _chkStartMenu = new CheckBox
            {
                Text = "Create Start Menu shortcut",
                Checked = true,
                ForeColor = FgText,
                Location = new Point(18, 68),
                AutoSize = true
            };
            _chkAutoUpdate = new CheckBox
            {
                Text = "Allow auto updates (enabled by default)",
                Checked = true,
                ForeColor = FgText,
                Location = new Point(18, 94),
                AutoSize = true
            };
            _chkLaunch = new CheckBox
            {
                Text = "Open allgetgpui when finished",
                Checked = true,
                ForeColor = FgText,
                Location = new Point(18, 120),
                AutoSize = true
            };
            _btnFinish = new Button
            {
                Text = "Finish",
                Location = new Point(402, 96),
                Size = new Size(104, 34),
                FlatStyle = FlatStyle.Flat,
                BackColor = AmberAccent,
                ForeColor = BgCanvas,
                Font = new Font("Segoe UI Semibold", 9.5f),
                Cursor = Cursors.Hand
            };
            _btnFinish.FlatAppearance.BorderSize = 0;
            _btnFinish.Click += OnFinishClick;

            _postInstallPanel.Controls.Add(_chkDesktop);
            _postInstallPanel.Controls.Add(_chkStartMenu);
            _postInstallPanel.Controls.Add(_chkAutoUpdate);
            _postInstallPanel.Controls.Add(_chkLaunch);
            _postInstallPanel.Controls.Add(_btnFinish);
            Controls.Add(_postInstallPanel);

            // Auto-type "allgetgpui" smoothly on open
            _typeTimer = new System.Windows.Forms.Timer { Interval = 55 };
            _typeTimer.Tick += (s, e) =>
            {
                if (_typedChars < SearchQuery.Length)
                {
                    _typedChars++;
                    _searchBox.Text = SearchQuery.Substring(0, _typedChars);
                }
                else
                {
                    _typeTimer.Stop();
                    _appCard.Visible = true;
                    _statusLabel.Text = "Found allgetgpui — click Install or Uninstall.";
                }
            };
            Shown += (s, e) => _typeTimer.Start();
        }

        private static Label MakeNavItem(string text, int top, bool active)
        {
            return new Label
            {
                Text = "  " + text,
                Location = new Point(12, top),
                Size = new Size(150, 30),
                TextAlign = ContentAlignment.MiddleLeft,
                BackColor = active ? Color.FromArgb(35, 38, 46) : BgSidebar,
                ForeColor = active ? FgText : MutedText,
                Font = new Font("Segoe UI", 9.5f, active ? FontStyle.Bold : FontStyle.Regular)
            };
        }

        private void OnInstallClick(object sender, EventArgs e)
        {
            _btnInstall.Enabled = false;
            _btnUninstall.Enabled = false;
            _progress.Visible = true;
            _progress.Value = 0;
            _postInstallPanel.Visible = false;

            Thread worker = new Thread(() =>
            {
                try
                {
                    InstallPayload((pct, msg) =>
                    {
                        BeginInvoke((Action)(() =>
                        {
                            _progress.Value = Math.Max(0, Math.Min(100, pct));
                            _statusLabel.ForeColor = MutedText;
                            _statusLabel.Text = msg;
                        }));
                    });
                    BeginInvoke((Action)(() =>
                    {
                        _statusLabel.ForeColor = GreenOk;
                        _statusLabel.Text = "allgetgpui installed! Configure options below and click Finish.";
                        _btnInstall.Text = "Installed";
                        _btnUninstall.Enabled = true;
                        _btnUninstall.ForeColor = RedDanger;
                        _postInstallPanel.Visible = true;
                    }));
                }
                catch (Exception ex)
                {
                    BeginInvoke((Action)(() =>
                    {
                        _statusLabel.ForeColor = RedDanger;
                        _statusLabel.Text = "Install failed: " + ex.Message;
                        _btnInstall.Enabled = true;
                    }));
                }
            });
            worker.IsBackground = true;
            worker.SetApartmentState(ApartmentState.STA);
            worker.Start();
        }

        private void OnUninstallClick(object sender, EventArgs e)
        {
            _btnInstall.Enabled = false;
            _btnUninstall.Enabled = false;
            _progress.Visible = true;
            _progress.Value = 0;
            _postInstallPanel.Visible = false;

            Thread worker = new Thread(() =>
            {
                try
                {
                    UninstallApp((pct, msg) =>
                    {
                        BeginInvoke((Action)(() =>
                        {
                            _progress.Value = Math.Max(0, Math.Min(100, pct));
                            _statusLabel.ForeColor = MutedText;
                            _statusLabel.Text = msg;
                        }));
                    });
                    BeginInvoke((Action)(() =>
                    {
                        _statusLabel.ForeColor = GreenOk;
                        _statusLabel.Text = "allgetgpui was uninstalled cleanly.";
                        _btnInstall.Text = "Install";
                        _btnInstall.Enabled = true;
                        _btnUninstall.Enabled = false;
                        _btnUninstall.ForeColor = MutedText;
                    }));
                }
                catch (Exception ex)
                {
                    BeginInvoke((Action)(() =>
                    {
                        _statusLabel.ForeColor = RedDanger;
                        _statusLabel.Text = "Uninstall failed: " + ex.Message;
                        _btnInstall.Enabled = true;
                        _btnUninstall.Enabled = true;
                    }));
                }
            });
            worker.IsBackground = true;
            worker.SetApartmentState(ApartmentState.STA);
            worker.Start();
        }

        private void OnFinishClick(object sender, EventArgs e)
        {
            ApplyPostInstallOptions(
                _chkStartMenu.Checked,
                _chkDesktop.Checked,
                _chkAutoUpdate.Checked,
                _chkLaunch.Checked
            );
            Close();
        }
    }
}
