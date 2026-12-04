using System.Diagnostics;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;

public sealed class UninstallerContext
{
    private readonly string backend;
    public string GameName { get; } = JsonSerializer.Deserialize<string>(
        File.ReadAllText(Path.Combine(AppContext.BaseDirectory, "game-name.json")))!;
    public string InstallDirectory => Path.GetDirectoryName(Path.GetDirectoryName(backend))!;
    public string AssetsDirectory => Path.Combine(AppContext.BaseDirectory, "ui");
    public InstallerWindowOptions? Window { get; } = JsonSerializer.Deserialize<InstallerWindowOptions>(
        File.ReadAllText(Path.Combine(AppContext.BaseDirectory, "window-options.json")),
        new JsonSerializerOptions { PropertyNameCaseInsensitive = true });
    public bool Uninstalling { get; private set; }
    public bool Uninstalled { get; private set; }

    internal UninstallerContext(string backend) => this.backend = backend;

    public async Task<int> UninstallAsync()
    {
        if (Uninstalling || Uninstalled)
            throw new InvalidOperationException("Uninstallation already started or completed.");

        Uninstalling = true;
        try
        {
            var start = new ProcessStartInfo(backend) { UseShellExecute = false };
            foreach (var argument in new[] { "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART" })
                start.ArgumentList.Add(argument);
            using var process = Process.Start(start) ?? throw new IOException("Could not start uninstallation.");
            await process.WaitForExitAsync();
            Uninstalled = process.ExitCode == 0;
            return process.ExitCode;
        }
        finally { Uninstalling = false; }
    }
}

internal static class Program
{
    [STAThread]
    private static void Main(string[] args)
    {
        ApplicationConfiguration.Initialize();
        try
        {
            if (args.Length == 0)
                throw new ArgumentException("Open Windows Installed Apps and choose Uninstall.");
            var backend = Path.GetFullPath(args[0]);
            var path = Path.GetFullPath(Environment.ProcessPath!);
            if (!File.Exists(backend) || !IsInnoUninstaller(backend))
                throw new FileNotFoundException("The Inno Setup uninstaller is missing.", backend);

            if (args.Length == 1)
            {
                if (!string.Equals(Path.GetDirectoryName(path), Path.GetDirectoryName(backend),
                    StringComparison.OrdinalIgnoreCase))
                    throw new ArgumentException("Run Uninstall from Windows Installed Apps.");
                LaunchTemporaryCopy(path, backend);
                return;
            }
            var parentId = int.Parse(args[1], System.Globalization.CultureInfo.InvariantCulture);
            using (var launcher = Process.GetProcessById(parentId))
            using (var ready = EventWaitHandle.OpenExisting("Local\\RusticUninstallReady-" + parentId))
            {
                // Open the process handle while the launcher is still waiting.
                _ = launcher.SafeHandle;
                ready.Set();
                launcher.WaitForExit();
            }

            var appKey = Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(backend.ToUpperInvariant())));
            using var instance = new Mutex(true, "Local\\RusticUninstall-" + appKey, out var first);
            if (!first) return;
            var context = new UninstallerContext(backend);
            using var form = new UninstallerUi(context);
            context.Window?.Apply(form);
            form.FormClosing += (_, e) => { if (context.Uninstalling) e.Cancel = true; };
            Application.Run(form);
        }
        catch (Exception error) { MessageBox.Show(error.Message, "Uninstaller could not start"); }
    }

    private static bool IsInnoUninstaller(string path)
    {
        var name = Path.GetFileNameWithoutExtension(path);
        return name.Length >= 8 && name.StartsWith("unins", StringComparison.OrdinalIgnoreCase)
            && name[5..].All(char.IsAsciiDigit)
            && Path.GetExtension(path).Equals(".exe", StringComparison.OrdinalIgnoreCase);
    }

    private static void LaunchTemporaryCopy(string path, string backend)
    {
        // Running outside the installation lets Inno Setup remove the installed UI executable.
        var directory = Directory.CreateTempSubdirectory("RusticUninstall-").FullName;
        try
        {
            var executable = Path.Combine(directory, "uninstall-ui.exe");
            File.Copy(path, executable);
            var start = new ProcessStartInfo(executable)
            {
                UseShellExecute = false,
                WorkingDirectory = directory,
            };
            start.ArgumentList.Add(backend);
            start.ArgumentList.Add(Environment.ProcessId.ToString(System.Globalization.CultureInfo.InvariantCulture));
            // A named event lets the child wait for the original executable to be unlocked.
            using var ready = new EventWaitHandle(false, EventResetMode.ManualReset,
                "Local\\RusticUninstallReady-" + Environment.ProcessId);
            using var child = Process.Start(start) ?? throw new IOException("Could not start the custom uninstaller.");
            StartCleanup(directory, child.Id);
            if (!ready.WaitOne(TimeSpan.FromMinutes(1)))
                throw new IOException("The custom uninstaller did not start.");
        }
        catch
        {
            try { Directory.Delete(directory, recursive: true); }
            catch (IOException) { }
            throw;
        }
    }

    private static void StartCleanup(string directory, int processId)
    {
        var start = new ProcessStartInfo(Path.Combine(Environment.SystemDirectory,
            "WindowsPowerShell", "v1.0", "powershell.exe"))
        {
            UseShellExecute = false,
            CreateNoWindow = true,
        };
        foreach (var argument in new[] { "-NoProfile", "-NonInteractive", "-Command",
            "Wait-Process -Id $env:RUSTIC_UNINSTALL_PID -ErrorAction SilentlyContinue; " +
            "Remove-Item -LiteralPath $env:RUSTIC_UNINSTALL_TEMP -Recurse -Force" })
            start.ArgumentList.Add(argument);
        start.Environment["RUSTIC_UNINSTALL_PID"] = processId.ToString(System.Globalization.CultureInfo.InvariantCulture);
        start.Environment["RUSTIC_UNINSTALL_TEMP"] = directory;
        using var cleanup = Process.Start(start);
    }
}
