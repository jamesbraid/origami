using uniffi.origami_ffi;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Origami.Logic;

namespace Origami.App;

/// <summary>The app's Diagnostics: the versions and this computer, then the selected machine as the core reports it (from the client's
/// snapshot, so reads never wait on QEMU). Each is a titled block of the core's text, with the machine's command line folded away
/// until asked for; Copy report copies all of it.</summary>
public sealed class DiagnosticsWindow : Window
{
    readonly ICoreClient _core;
    readonly Func<string?> _selected;
    readonly Func<string, (long Wakes, long Presents)> _screen;
    readonly TextBlock _title = new() { FontWeight = Microsoft.UI.Text.FontWeights.SemiBold, VerticalAlignment = VerticalAlignment.Center };
    readonly ContentControl _dot = new() { VerticalAlignment = VerticalAlignment.Center, IsTabStop = false };
    readonly TextBlock _state = new() { Foreground = Ui.Secondary, VerticalAlignment = VerticalAlignment.Center };
    Tone? _tone;
    readonly StackPanel _blocks = new() { Spacing = 12 };
    readonly Button _logs;
    readonly DispatcherQueueTimer _timer;
    string _versions = "", _host = "", _logsFile = "";
    string? _logsFor;

    /// <summary>The report as the window shows it, and what Copy report puts on the clipboard.</summary>
    public string ReportText { get; private set; } = "";
    /// <summary>The group titles on show, in order.</summary>
    public IReadOnlyList<string> TitlesForTest => _blocks.Children.OfType<StackPanel>().Select(p => ((TextBlock)p.Children[0]).Text).ToList();
    public bool ShowLogsEnabledForTest => _logs.IsEnabled;
    /// <summary>The folded values on show: the expander's title, whether it is open, and its text.</summary>
    public IReadOnlyList<(string Title, bool Expanded, string Text)> FoldsForTest => _blocks.Children.OfType<StackPanel>()
        .Select(p => (Expander)p.Children[2]).Where(e => e.Visibility == Visibility.Visible)
        .Select(e => ((string)e.Header, e.IsExpanded, ((TextBlock)e.Content).Text)).ToList();

    public DiagnosticsWindow(ICoreClient core, Func<string?> selectedKey, Func<string, (long, long)> screenCounts)
    {
        _core = core; _selected = selectedKey; _screen = screenCounts;
        Title = Ui.T(OrigamiUiString.Diagnostics);
        AppIcon.Apply(this);
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetAutomationId(_blocks, "diagnostics.report");
        var copy = new Button { Content = Ui.T(OrigamiUiString.CopyReport) };
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetAutomationId(copy, "diagnostics.copy");
        copy.Click += (_, _) => Copy();
        _logs = new Button { Content = Ui.T(OrigamiUiString.ShowLogs), IsEnabled = false };
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetAutomationId(_logs, "diagnostics.logs");
        _logs.Click += (_, _) => ShowLogs();
        var bar = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 12, Padding = new Thickness(16, 12, 16, 8), Children = { _title, new StackPanel { Orientation = Orientation.Horizontal, Spacing = 6, VerticalAlignment = VerticalAlignment.Center, Children = { _dot, _state } }, _logs, copy } };
        var grid = new Grid();
        grid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        grid.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        Grid.SetRow(bar, 0);
        var scroll = new ScrollViewer { Content = _blocks, Padding = new Thickness(16, 4, 16, 16) };
        Grid.SetRow(scroll, 1);
        grid.Children.Add(bar); grid.Children.Add(scroll);
        Content = grid;
        AppWindow.Resize(new Windows.Graphics.SizeInt32(720, 520));
        _timer = DispatcherQueue.GetForCurrentThread().CreateTimer();
        _timer.Interval = TimeSpan.FromSeconds(1);
        _timer.Tick += (_, _) => Refresh();
        _timer.Start();
        Closed += (_, _) => _timer.Stop();
        _ = LoadFactsAsync();
        Refresh();
    }

    /// <summary>The versions run programs and the host may open the GPU, so they are read off the UI thread, once.</summary>
    async Task LoadFactsAsync()
    {
        try
        {
            var (v, h) = await Task.Run(() => (_core.VersionText(), _core.HostText()));
            (_versions, _host) = (v, h);
            Refresh();
        }
        catch (Exception e) { App.Log("diagnostics: " + e.Message); }
    }

    public void Refresh()
    {
        OrigamiDiagnosticsGroup? machine = null;
        try
        {
            if (_selected() is { } key)
            {
                var d = _core.Diagnostics(key);
                var (wakes, presents) = _screen(key);
                var row = _core.Row(key);
                _title.Text = d.Name;
                _state.Text = row.Word;
                if (_tone != row.Tone) { _tone = row.Tone; _dot.Content = row.Tone == Tone.None ? null : Ui.Dot(row.Tone); }
                var report = _core.DiagnosticsReport(key, d.State, wakes, presents);
                machine = new OrigamiDiagnosticsGroup(d.Name, report.Text, report.FoldTitle is null ? null : new OrigamiDiagnosticsFold(report.FoldTitle, report.FoldText!));
                CheckLogs(key, row.Word);
            }
            else
            {
                _logsFor = null; _logsFile = ""; _logs.IsEnabled = false;
                _title.Text = Ui.T(OrigamiUiString.Diagnostics);
                _state.Text = "";
                _tone = null; _dot.Content = null;
            }
        }
        catch (Exception e) { machine = null; App.Log("diagnostics: could not read the machine: " + e.Message); }
        var groups = OrigamiFfiMethods.OrigamiDiagnosticsGroups(_versions, _host, machine);
        ReportText = OrigamiFfiMethods.OrigamiDiagnosticsText(groups);
        var list = groups.ToList();
        if (_blocks.Children.Count != list.Count)
        {
            _blocks.Children.Clear();
            foreach (var _ in list)
                _blocks.Children.Add(new StackPanel
                {
                    Spacing = 4,
                    Children =
                    {
                        new TextBlock { FontWeight = Microsoft.UI.Text.FontWeights.SemiBold },
                        new TextBlock { FontFamily = new Microsoft.UI.Xaml.Media.FontFamily("Cascadia Mono, Consolas"), IsTextSelectionEnabled = true, TextWrapping = TextWrapping.Wrap },
                        // Closed until asked for; a command line is long and runs on without spaces.
                        new Expander
                        {
                            Visibility = Visibility.Collapsed,
                            IsExpanded = false,
                            HorizontalAlignment = HorizontalAlignment.Stretch,
                            HorizontalContentAlignment = HorizontalAlignment.Left,
                            Content = new TextBlock { FontFamily = new Microsoft.UI.Xaml.Media.FontFamily("Cascadia Mono, Consolas"), IsTextSelectionEnabled = true, TextWrapping = TextWrapping.Wrap },
                        },
                    },
                });
        }
        for (var i = 0; i < list.Count; i++)
        {
            var block = (StackPanel)_blocks.Children[i];
            ((TextBlock)block.Children[0]).Text = list[i].Title;
            var text = (TextBlock)block.Children[1];
            if (text.Text != list[i].Text) text.Text = list[i].Text;
            var fold = (Expander)block.Children[2];
            fold.Visibility = list[i].Folded is null ? Visibility.Collapsed : Visibility.Visible;
            if (list[i].Folded is { } folded)
            {
                fold.Header = folded.Title;
                var value = (TextBlock)fold.Content;
                if (value.Text != folded.Text) value.Text = folded.Text;
            }
        }
    }

    /// <summary>Looks for the logs when the machine or its state changes (a start makes them), off the UI thread.</summary>
    void CheckLogs(string key, string word)
    {
        var sig = key + "|" + word;
        if (sig == _logsFor) return;
        _logsFor = sig;
        var dir = key.StartsWith(@"\\?\") ? key[4..] : key;
        _ = Task.Run(() => new[] { "runner.log", "serial.log" }.Select(f => Path.Combine(dir, "logs", f)).FirstOrDefault(File.Exists))
            .ContinueWith(t => DispatcherQueue.TryEnqueue(() =>
            {
                if (_logsFor != sig) return;
                _logsFile = t.Result ?? "";
                _logs.IsEnabled = t.Result is not null;
            }));
    }

    public void Copy()
    {
        var pkg = new Windows.ApplicationModel.DataTransfer.DataPackage();
        pkg.SetText(ReportText);
        Windows.ApplicationModel.DataTransfer.Clipboard.SetContent(pkg);
    }

    void ShowLogs()
    {
        if (File.Exists(_logsFile))
            System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo("explorer.exe", $"/select,\"{_logsFile}\"") { UseShellExecute = true });
    }
}
