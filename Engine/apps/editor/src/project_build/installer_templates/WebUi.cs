using Microsoft.Web.WebView2.Core;
using Microsoft.Web.WebView2.WinForms;
using System.Text.Json;

#if CUSTOM_UNINSTALLER
public sealed class UninstallerUi : Form
#else
public sealed class InstallerUi : Form
#endif
{
    private readonly WebView2 browser = new() { Dock = DockStyle.Fill };
#if CUSTOM_UNINSTALLER
    private readonly UninstallerContext context;
    public UninstallerUi(UninstallerContext context)
#else
    private readonly InstallerContext context;
    public InstallerUi(InstallerContext context)
#endif
    {
        this.context = context;
#if CUSTOM_UNINSTALLER
        Text = context.GameName + " Uninstall";
#else
        Text = context.GameName + " Setup";
#endif
        Width = 900; Height = 650;
        Controls.Add(browser);
        Shown += async (_, _) =>
        {
            try
            {
                // Keep browser cache writable even when setup is on read-only media.
                var environment = await CoreWebView2Environment.CreateAsync(null,
                    Path.Combine(Path.GetTempPath(), "RusticInstaller", Guid.NewGuid().ToString("N")));
                await browser.EnsureCoreWebView2Async(environment);
                var core = browser.CoreWebView2;
                core.SetVirtualHostNameToFolderMapping("installer.rustic", context.AssetsDirectory, CoreWebView2HostResourceAccessKind.DenyCors);
                core.NavigationStarting += (_, e) => { if (!Local(e.Uri)) e.Cancel = true; };
                core.NewWindowRequested += (_, e) => e.Handled = true;
                core.PermissionRequested += (_, e) => e.State = CoreWebView2PermissionState.Deny;
                core.Settings.AreHostObjectsAllowed = false;
                core.WebMessageReceived += Receive;
                var entry = JsonSerializer.Deserialize<string>(File.ReadAllText(Path.Combine(AppContext.BaseDirectory, "ui-entry.json")))!;
                browser.Source = new Uri("https://installer.rustic/" + string.Join("/", entry.Replace('\\', '/').Split('/').Select(Uri.EscapeDataString)));
            }
            catch (Exception error) { MessageBox.Show("Install Microsoft Edge WebView2 Runtime, then retry. " + error.Message, Text); Close(); }
        };
    }
    private static bool Local(string uri) => Uri.TryCreate(uri, UriKind.Absolute, out var parsed)
        && parsed.Scheme == "https" && parsed.Host == "installer.rustic" && parsed.IsDefaultPort;
    private void Send(object message) => browser.CoreWebView2.PostWebMessageAsJson(JsonSerializer.Serialize(message));
    private async void Receive(object? sender, CoreWebView2WebMessageReceivedEventArgs e)
    {
        if (!Local(e.Source)) return;
        try
        {
            using var message = JsonDocument.Parse(e.WebMessageAsJson);
            var root = message.RootElement;
            switch (root.GetProperty("type").GetString())
            {
#if CUSTOM_UNINSTALLER
                case "ready": Send(new { type = "ready", name = context.GameName, directory = context.InstallDirectory,
#else
                case "ready": Send(new { type = "ready", name = context.GameName, directory = context.DefaultDirectory,
#endif
                    window = new { titleBar = FormBorderStyle != FormBorderStyle.None,
                        resizable = context.Window?.Resizable ?? true,
                        minimizeButton = MinimizeBox, maximizeButton = MaximizeBox } }); break;
#if CUSTOM_UNINSTALLER
                case "uninstall":
                    if (context.Uninstalling || context.Uninstalled) return;
                    Send(new { type = "uninstalling" });
                    var code = await context.UninstallAsync();
                    Send(new { type = code == 0 ? "complete" : "error", exitCode = code });
                    break;
                case "close": if (!context.Uninstalling) Close(); break;
#else
                case "install":
                    if (context.Installing || context.Installed) return;
                    var directory = root.TryGetProperty("directory", out var path) ? path.GetString()! : context.DefaultDirectory;
                    var shortcut = root.TryGetProperty("desktopShortcut", out var option) && option.GetBoolean();
                    Send(new { type = "installing" });
                    var code = await context.InstallAsync(directory, shortcut);
                    Send(new { type = code == 0 ? "complete" : "error", exitCode = code });
                    break;
                case "close": if (!context.Installing) Close(); break;
#endif
                case "minimize": if (MinimizeBox) WindowState = FormWindowState.Minimized; break;
                case "toggleMaximize": InstallerWindowCommands.ToggleMaximize(this); break;
                case "drag": InstallerWindowCommands.Drag(this); break;
                case "resize": InstallerWindowCommands.Resize(this, context.Window, root.GetProperty("edge").GetString()!); break;
            }
        }
        catch (Exception error) { Send(new { type = "error", message = error.Message }); }
    }
}
