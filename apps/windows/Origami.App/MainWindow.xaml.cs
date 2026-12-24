using uniffi.origami_ffi;
using Microsoft.UI;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Automation;
using Peers = Microsoft.UI.Xaml.Automation.Peers;
using Origami.Logic;
using Windows.UI;

namespace Origami.App;

public sealed partial class MainWindow : Window
{
    readonly ICoreClient _core;
    readonly SettingsStore _store;
    // One settings object for every window: a copy per window would overwrite the others' saves.
    static AppSettings _shared = new();
    AppSettings _settings { get => _shared; set => _shared = value; }
    readonly DispatcherQueue _ui;
    // Console, Diagnostics and install windows belong to their machine, whichever window shows it.
    static readonly Dictionary<string, ConsoleWindow> _consoles = new();
    /// <summary>What each window shows: the library window's selection and the machine windows, each with one machine. The core owns the rules.</summary>
    static readonly OrigamiWorkspace Ws = new();
    static readonly Dictionary<uint, MainWindow> s_windows = new();
    static bool s_quitting;
    readonly uint _wid;
    bool _prefsOpen, _closeApproved, _installQuitApproved, _closed, _syncingList, _restored;
    string? _attachedKey, _modeKey;
    int _refreshQueued;

    // ---- upgrading an older machine ----------------------------------------------------------

    readonly Dictionary<string, Problem> _upgradeFailed = new();
    readonly HashSet<string> _upgrading = new();

    public bool UpgradeCardForTest => CardKindsForTest.Contains(CardActionKind.Upgrade);
    public string UpgradeErrorForTest => _upgradeFailed.Values.FirstOrDefault()?.Message ?? "";

    async void RunUpgrade()
    {
        if (SelectedKey is not { } key || !_upgrading.Add(key)) return;
        _upgradeFailed.Remove(key);
        var name = _core.Machines().FirstOrDefault(m => m.Key == key)?.Name ?? "";
        Refresh();
        try
        {
            await _core.UpgradeAsync(key);
            Say(OrigamiFfiMethods.OrigamiToast(new OrigamiToastKind.Upgraded(name), OrigamiPlatform.Windows).Text);
        }
        catch (Exception e) { _upgradeFailed[key] = _core.ProblemOf(e); }
        _upgrading.Remove(key);
        Refresh();
    }

    /// <summary>Upgrade with firmware files the person picks, after a download failed.</summary>
    async Task ChooseFirmwareAsync(string key)
    {
        PathPicker.Hwnd = Hwnd;
        if (await PathPicker.PickFileAsync() is not { } prom) return;
        var ioProm = await PathPicker.PickFileAsync();
        if (!_upgrading.Add(key)) return;
        _upgradeFailed.Remove(key);
        var name = _core.Machines().FirstOrDefault(m => m.Key == key)?.Name ?? "";
        Refresh();
        try
        {
            await _core.UpgradeWithAsync(key, prom, ioProm);
            Say(OrigamiFfiMethods.OrigamiToast(new OrigamiToastKind.Upgraded(name), OrigamiPlatform.Windows).Text);
        }
        catch (Exception e) { _upgradeFailed[key] = _core.ProblemOf(e); }
        _upgrading.Remove(key);
        Refresh();
    }

    /// <summary>The library window (id 0), or a machine window: one machine, no sidebar.</summary>
    public MainWindow(ICoreClient core, SettingsStore store, uint window = 0)
    {
        _core = core; _store = store; _wid = window;
        if (IsLibrary) _settings = store.Load();
        s_windows[_wid] = this;
        _ui = DispatcherQueue.GetForCurrentThread();
        InitializeComponent();
        Title = AppTitleBar.Title = Ui.T(OrigamiUiString.Origami);
        HeroStart.Content = Ui.T(OrigamiUiString.Start);
        NewMachineText.Text = Ui.T(OrigamiUiString.NewMachine);
        StartingText.Text = Ui.T(OrigamiUiString.StartingUpTheSystem);
        DropHint.CornerRadius = new CornerRadius(Tokens.Radius.Control);
        if (AppIcon.Apply(this))
        {
            try { TitleIcon.ImageSource = new Microsoft.UI.Xaml.Media.Imaging.BitmapImage(new Uri(AppIcon.Path)); } catch { }
        }
        ExtendsContentIntoTitleBar = true;
        SetTitleBar(AppTitleBar);
        // Without Mica (Windows 10, some remote sessions) the window paints a plain theme background.
        if (!Microsoft.UI.Composition.SystemBackdrops.MicaController.IsSupported())
        {
            SystemBackdrop = null;
            Root.Background = (Brush)Application.Current.Resources["ApplicationPageBackgroundThemeBrush"];
        }
        Display.WindowHandle = () => WinRT.Interop.WindowNative.GetWindowHandle(this);
        Display.PointerModeChanged = RefreshPointerUi;
        Display.Shortcut = OnDisplayShortcut;

        LibraryHeading.Text = Ui.T(OrigamiUiString.Machines);
        BuildToolbar();
        BuildAccelerators();
        if (IsLibrary) BuildLibrary();
        else { Pane.Visibility = Visibility.Collapsed; LibraryColumn.Width = new GridLength(0); OpenWindowButton.Visibility = Visibility.Collapsed; }
        var own = OrigamiFfiMethods.OrigamiInOwnWindow("");
        OwnWindowShow.Content = own.Show; OwnWindowBring.Content = own.BringBack;
        OwnWindowShow.Click += (_, _) => { if (SelectedKey is { } k && Ws.WindowOf(k) is { } id) Raise(id); };
        OwnWindowBring.Click += (_, _) => { if (SelectedKey is { } k && Ws.WindowOf(k) is { } id && s_windows.TryGetValue(id, out var w)) w.BringBack(); };
        ToolTipService.SetToolTip(PaneToggle, Ui.T(OrigamiUiString.ShowOrHideTheLibrary));
        AutomationProperties.SetName(PaneToggle, Ui.T(OrigamiUiString.ShowOrHideTheLibrary));
        ToolTipService.SetToolTip(GuideBack, Ui.T(OrigamiUiString.Machines));
        AutomationProperties.SetName(GuideBack, Ui.T(OrigamiUiString.Machines));

        // A click or an arrow selects and shows; nothing starts, stops or closes.
        Library.SelectionChanged += (_, _) =>
        {
            if (_rebuilding || _syncingList) return;
            if ((Library.SelectedItem as ListViewItem)?.Tag is string k) Select(k); else Refresh();
        };
        Sizer.Dragged = dy => ResizePanel(-dy);
        Sizer.Released = () => _store.Save(_settings);
        Library.KeyDown += (_, e) =>
        {
            // Delete is the library's, not the window's: a text box that has focus keeps it.
            if (e.Key == Windows.System.VirtualKey.Delete && SelectedKey != null) { Invoke("machine.remove"); e.Handled = true; }
            // Return on a row gives the machine the keyboard, or raises the window it is in.
            else if (e.Key == Windows.System.VirtualKey.Enter && SelectedKey is { } k) { if (Ws.WindowOf(k) is { } id) Raise(id); else FocusGuest(); e.Handled = true; }
        };
        PaneToggle.Click += (_, _) => Invoke("window.library");
        Library.AllowDrop = true;
        Library.DragOver += (_, e) => _ = OverAsync(e, OrigamiDropKind.DiskImage);
        Library.Drop += (_, e) => _ = DropAsync(e, OrigamiDropKind.DiskImage);
        Stage.DragOver += (_, e) => _ = OverAsync(e, OrigamiDropKind.CdImage);
        Stage.Drop += (_, e) => _ = DropAsync(e, OrigamiDropKind.CdImage);
        Stage.DragLeave += (_, _) => DropHint.Visibility = Visibility.Collapsed;
        GuideBack.Click += (_, _) => ShowGuide(false);
        GuideShow.Click += (_, _) => ShowGuide(true);
        ToolTipService.SetToolTip(GuideShow, Ui.T(OrigamiUiString.InstallIrix));
        AutomationProperties.SetName(GuideShow, Ui.T(OrigamiUiString.InstallIrix));
        NewMachineButton.Click += (_, _) => Invoke("machine.new");
        EmptyDiagnostics.Content = Ui.T(OrigamiUiString.Diagnostics); EmptyDiagnostics.Click += (_, _) => Invoke("window.diagnostics");
        EmptyAbout.Content = Ui.T(OrigamiUiString.AboutOrigami); EmptyAbout.Click += (_, _) => Invoke("app.about");
        EmptyButton.Click += (_, _) => Invoke("machine.new");
        HeroStart.Click += (_, _) => Invoke("machine.start");

        Settings.Core = core;
        Settings.Ask = AskAsync;
        Settings.Saved += s => { _store.Save(s); ApplySettings(s); };
        Settings.Closed += () => { _prefsOpen = false; Refresh(); };

        // Core callbacks arrive on the core's thread; hop to the UI thread.
        // One refresh per burst; console output and pictures of an attached screen change nothing it shows.
        _onEvent = e =>
        {
            if (e.Kind == MachineEventKind.ConsoleOutput && _guideShown && e.Key == SelectedKey) _ui.TryEnqueue(RefreshGuide);
            if (e.Kind == MachineEventKind.ConsoleOutput || (e.Kind == MachineEventKind.DisplayChanged && Display.Attached)) return;
            if (Interlocked.Exchange(ref _refreshQueued, 1) == 0 && !_ui.TryEnqueue(() =>
            {
                _refreshQueued = 0;
                try { Refresh(); } catch (Exception ex) { App.Log("refresh failed: " + ex); }
            })) _refreshQueued = 0;
        };
        _core.Events += _onEvent;

        Ui.Attach(Root);
        Root.ActualThemeChanged += (_, _) =>
        {
            _ui.TryEnqueue(Ui.Retheme);
            foreach (var (img, id) in _rowStills) img.Source = RowArt(id);
            _rowSigs.Clear();
            Refresh();
        };
        Activated += (_, a) => { if (a.WindowActivationState == WindowActivationState.Deactivated) Display.LoseFocus(); };
        AppWindow.Closing += OnClosing;
        Closed += (_, _) => OnClosed();
        if (IsLibrary) _ui.TryEnqueue(DispatcherQueuePriority.Low, FocusLibrary); // no key reaches a guest until the person chooses
        try { Refresh(); } catch (Exception e) { App.Log("first refresh failed: " + e.Message); }
        // A machine can end with no event the app sees (its runner or QEMU dies): look again every two seconds.
        _recheck = _ui.CreateTimer();
        _recheck.Interval = TimeSpan.FromSeconds(2);
        _recheck.Tick += (_, _) => { try { Refresh(); } catch (Exception ex) { App.Log("recheck failed: " + ex.Message); } };
        _recheck.Start();
    }

    DispatcherQueueTimer? _recheck;
    Action<MachineEvent>? _onEvent;

    /// <summary>Takes a saved setting into effect at once: pointer mode and quit prompt are read from it; a new library folder is listed now.</summary>
    public void ApplySettings(AppSettings s)
    {
        var want = s.LibraryRoot is { Length: > 0 } r ? r : AppSettings.DefaultLibraryRoot();
        var newRoot = want != _core.LibraryRoot ? want : null;
        _settings = s; _modeKey = null;
        if (newRoot is not null)
        {
            // Another folder is another set of machines: the saved selection and windows are for the old one.
            foreach (var id in Ws.Reset()) CloseMachineWindow(id);
            _settings.WorkspaceState = "";
            _restored = true;
        }
        if (newRoot is not null)
            _ = Task.Run(() => { try { _core.SetLibraryRoot(newRoot); } catch (Exception e) { App.Log("library folder: " + e.Message); } });
        Refresh();
    }

    // ---- accessors for the automation (self-test) hooks ------------------------------------

    public DisplayView DisplayViewForTest => Display;
    public bool DisplayVisibleForTest => Display.Visibility == Visibility.Visible;

    /// <summary>The names of toolbar buttons with no tooltip.</summary>
    public string[] ToolbarWithoutTipForTest => Toolbar.PrimaryCommands.Concat(Toolbar.SecondaryCommands).OfType<FrameworkElement>()
        .Where(e => (e is AppBarButton || e is AppBarToggleButton) && string.IsNullOrEmpty(ToolTipService.GetToolTip(e) as string))
        .Select(e => e.Name).Concat(string.IsNullOrEmpty(ToolTipService.GetToolTip(PowerSplit) as string) ? new[] { PowerSplit.Name } : Array.Empty<string>()).ToArray();

    /// <summary>The names of the primary and the More commands, in order, for the layout check.</summary>
    public string[] PrimaryCommandNamesForTest => Toolbar.PrimaryCommands.OfType<FrameworkElement>().Where(e => e is not AppBarSeparator).Select(e => e.Name).ToArray();
    public string[] SecondaryCommandNamesForTest => Toolbar.SecondaryCommands.OfType<FrameworkElement>().Select(e => e.Name).ToArray();
    /// <summary>Whether a toolbar command is on show in the bar, not hidden for the machine's state.</summary>
    public bool CommandShownForTest(string name) => ((FrameworkElement)((FrameworkElement)Content).FindName(name)).Visibility == Visibility.Visible;

    /// <summary>What the title bar holds: its title and whether it carries anything else.</summary>
    public string TitleBarTitleForTest => AppTitleBar.Title;
    public bool TitleBarHasContentForTest => AppTitleBar.Content is not null;

    /// <summary>Presses a toolbar button the way a click does, through its automation pattern.</summary>
    public void PressToolbarForTest(string name)
    {
        var button = (Control)((FrameworkElement)Content).FindName(name);
        if (!button.IsEnabled) return; // a disabled button refuses automation, as a click does nothing
        var peer = Microsoft.UI.Xaml.Automation.Peers.FrameworkElementAutomationPeer.CreatePeerForElement(button);
        if (peer.GetPattern(Microsoft.UI.Xaml.Automation.Peers.PatternInterface.Toggle) is Microsoft.UI.Xaml.Automation.Provider.IToggleProvider t) t.Toggle();
        else (peer.GetPattern(Microsoft.UI.Xaml.Automation.Peers.PatternInterface.Invoke) as Microsoft.UI.Xaml.Automation.Provider.IInvokeProvider)?.Invoke();
    }

    /// <summary>A key pressed over the screen that matches a command's shortcut; true when a command took it.</summary>
    bool OnDisplayShortcut(int vk, bool ctrl, bool shift, bool alt)
    {
        if (Accelerator.MachineDigit(vk, ctrl, shift, alt) is > 0 and var row) { SelectRow(row); return true; }
        foreach (var c in _commands)
        {
            if (!Accelerator.TryParse(c.WindowsAccelerator, out var a) || !a.TakenOverGuest) continue;
            if (a.VirtualKey != vk || a.Ctrl != ctrl || a.Shift != shift || a.Alt != alt) continue;
            Invoke(c.Id);
            return true;
        }
        return false;
    }

    /// <summary>The machine this window acts on: the library window's selection, or the one a machine window holds.</summary>
    public string? SelectedKey => Ws.Selection(_wid);
    public bool IsLibrary => _wid == 0;
    /// <summary>The state word in the page header.</summary>
    public string PillTextForTest => HeaderState.Text;
    public string LibraryHeadingForTest => LibraryHeading.Text;
    public int LibraryCount => Library.Items.Count;
    /// <summary>The words of the last toast, or of the last note when no toast was needed.</summary>
    public string StatusForTest => _lastSaid;
    /// <summary>The last View menu scale command run, for the self-test: the status line it sets can be replaced at once.</summary>
    public string? LastViewCommand { get; private set; }
    public void FocusLibrary() => Library.Focus(FocusState.Programmatic);
    /// <summary>The window and the machine windows, library first, for the self-test.</summary>
    public static IReadOnlyList<MainWindow> AllWindows => s_windows.OrderBy(p => p.Key).Select(p => p.Value).ToList();
    static MainWindow LibraryWindow => s_windows[0];
    public bool LibraryShown => _paneOpen;
    public IReadOnlyList<CommandInfo> Commands => _commands;
    /// <summary>Command ID to its shortcut text, for the shortcuts check.</summary>
    public IReadOnlyDictionary<string, string?> Shortcuts => _shortcuts;
    public IntPtr Hwnd => WinRT.Interop.WindowNative.GetWindowHandle(this);
    bool Dark => Root.ActualTheme == ElementTheme.Dark;

    // ---- library ----------------------------------------------------------------------------

    // ---- stills and measured colours --------------------------------------------------------

    static readonly string IdentityDir = Path.Combine(AppContext.BaseDirectory, "identity");
    readonly StillCatalog _stills = LoadStills();
    readonly List<(Image Img, string Id)> _rowStills = new();
    public int LibraryStills { get; private set; }
    public string ChassisHex(string key) { var c = ChassisOf(_core.Machines().First(x => x.Key == key)); return $"#{c.R:x2}{c.G:x2}{c.B:x2}"; }
    /// <summary>The screen position of a library row's centre, for a real click in a self-test.</summary>
    public (int X, int Y)? RowCenter(string key)
    {
        foreach (ListViewItem it in Library.Items)
            if ((string?)it.Tag == key)
            {
                var s = Root.XamlRoot.RasterizationScale;
                var p = it.TransformToVisual(null).TransformPoint(new Windows.Foundation.Point(it.ActualWidth / 2, it.ActualHeight / 2));
                var pt = new Win32.POINT { X = (int)(p.X * s), Y = (int)(p.Y * s) };
                Win32.ClientToScreen(Hwnd, ref pt);
                return (pt.X, pt.Y);
            }
        return null;
    }
    public int ConsolesOpen => _consoles.Count;
    public void CloseConsoles() { foreach (var c in _consoles.Values.ToList()) c.Close(); }
    public bool HeroShowsStill => HeroImage.Source != null;

    static StillCatalog LoadStills()
    {
        try { return StillCatalog.Parse(File.ReadAllText(Path.Combine(IdentityDir, "stills", "manifest.json"))); }
        catch (Exception e) when (e is IOException or System.Text.Json.JsonException) { App.Log("no stills manifest: " + e.Message); return StillCatalog.Empty; }
    }

    Still? StillOf(MachineSummary m) => _stills.Resolve(m.Product, m.Topology);

    static Microsoft.UI.Xaml.Media.Imaging.BitmapImage? Art(string id, string file)
    {
        var path = Path.Combine(IdentityDir, "stills", id, file);
        return File.Exists(path) ? new Microsoft.UI.Xaml.Media.Imaging.BitmapImage(new Uri(path)) : null;
    }

    Microsoft.UI.Xaml.Media.Imaging.BitmapImage? RowArt(string id) => Art(id, $"34-{(Dark ? "dark" : "light")}@2x.png");

    /// <summary>The measured chassis colour from the stills manifest; a hash-derived one only for a machine with no still.</summary>
    Color ChassisOf(MachineSummary m) =>
        StillOf(m) is { } s ? Color.FromArgb(255, (byte)(s.Rgb >> 16), (byte)(s.Rgb >> 8), (byte)s.Rgb) : ChassisColor(m.Product);

    static readonly (string Match, Color Color)[] Chassis =
    {
        ("octane2", Color.FromArgb(255, 0x3B, 0x6F, 0xD1)),
        ("octane", Color.FromArgb(255, 0x1B, 0xA3, 0x9C)),
        ("o2", Color.FromArgb(255, 0x6B, 0x5B, 0xD6)),
        ("fuel", Color.FromArgb(255, 0xC8, 0x3B, 0x3B)),
        ("tezro", Color.FromArgb(255, 0x80, 0x4B, 0xB0)),
        ("origin", Color.FromArgb(255, 0x55, 0x58, 0x60)),
        ("onyx", Color.FromArgb(255, 0x44, 0x55, 0x6E)),
    };

    /// <summary>The product's chassis colour; an unknown product gets a stable one from its name.</summary>
    static Color ChassisColor(string product)
    {
        var p = product.ToLowerInvariant();
        foreach (var (m, c) in Chassis) if (p.Contains(m)) return c;
        var h = (uint)p.GetHashCode();
        return Color.FromArgb(255, (byte)(80 + h % 120), (byte)(80 + (h >> 8) % 120), (byte)(80 + (h >> 16) % 120));
    }


    /// <summary>A library row's parts: the name (cut in the middle to fit), the second line and the dot before it.</summary>
    sealed record RowParts(ListViewItem Item, Grid Row, TextBlock Name, TextBlock Line, ContentControl DotHost, StackPanel Text, FontIcon Mark, string FullName);
    readonly Dictionary<string, RowParts> _rows = new();
    readonly Dictionary<string, Tone> _rowTone = new();
    readonly Dictionary<string, string> _rowSigs = new();
    bool _paneOpen = true;
    /// <summary>The tooltip and accessible label the core wrote for a row, for the self-test.</summary>
    public string? RowDescriptionForTest(string key) => _rows.GetValueOrDefault(key) is { } r ? AutomationProperties.GetName(r.Item) : null;
    /// <summary>The name a row shows after the middle was cut out, and the second line it shows.</summary>
    public string? RowNameForTest(string key) => _rows.GetValueOrDefault(key)?.Name.Text;
    public string? RowLineForTest(string key) => _rows.GetValueOrDefault(key)?.Line.Text;
    /// <summary>Whether a row draws a status dot beside its second line.</summary>
    public bool RowHasDotForTest(string key) => _rows.GetValueOrDefault(key)?.DotHost.Content is not null;

    // Clearing the list raises SelectionChanged, which would refresh and rebuild again mid-Clear (COMException 0x8000FFFF).
    bool _rebuilding;

    /// <summary>Rebuilds the library list after machines were added.</summary>
    public void Reload()
    {
        if (!IsLibrary) { LibraryWindow.Reload(); return; }
        _rebuilding = true;
        try { Library.Items.Clear(); _rows.Clear(); _rowTone.Clear(); _rowSigs.Clear(); _rowStills.Clear(); BuildLibrary(); }
        finally { _rebuilding = false; }
        Refresh();
    }

    /// <summary>Rebuilds the list when the core's library changed (the first read can land after the window opens), then tells the
    /// selection model, which keeps the selection or falls back from a machine that went.</summary>
    void SyncLibrary()
    {
        var machines = _core.Machines();
        var keys = machines.Select(x => x.Key).ToList();
        var shown = Library.Items.OfType<ListViewItem>().Select(i => (string?)i.Tag).ToList();
        if (!keys.SequenceEqual(shown!))
        {
            _rebuilding = true;
            try { Library.Items.Clear(); _rows.Clear(); _rowTone.Clear(); _rowSigs.Clear(); _rowStills.Clear(); BuildLibrary(); }
            finally { _rebuilding = false; }
        }
        SyncWorkspace(machines);
    }

    static bool IsUp(MachineState s) => s is MachineState.Running or MachineState.Starting or MachineState.Paused or MachineState.Stopping or MachineState.LeftRunning;

    /// <summary>Gives the selection model the rows in order with which are up; windows of machines that went close.</summary>
    void SyncWorkspace(IReadOnlyList<MachineSummary> machines)
    {
        var rows = machines.Select(m => new OrigamiWorkspaceRow(m.Key, IsUp(m.State))).ToArray();
        foreach (var id in Ws.LibraryChanged(rows)) CloseMachineWindow(id);
        if (!_restored && machines.Count > 0) { _restored = true; RestoreWorkspace(); }
        var want = Ws.Selection(0);
        if (want == ((Library.SelectedItem as ListViewItem)?.Tag as string)) return;
        _syncingList = true;
        try { Library.SelectedItem = want is null ? null : RowFor(want); }
        finally { _syncingList = false; }
    }

    /// <summary>The selection and the running machines' windows of the last session. Nothing starts: restoring selects and shows.</summary>
    void RestoreWorkspace()
    {
        var r = Ws.Restore(_settings.WorkspaceState);
        if (r.Sidebar != _paneOpen) SetPane(r.Sidebar);
        foreach (var w in r.Windows) OpenMachineWindow(w.Window);
    }

    /// <summary>Keeps the selection and the machine windows for the next launch, in the settings file.</summary>
    void SaveWorkspace()
    {
        _settings.WorkspaceState = Ws.State();
        try { _store.Save(_settings); }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException) { App.Log("workspace not saved: " + e.Message); }
    }

    /// <summary>A click, an arrow or a shortcut in the sidebar: the machine shows at once.</summary>
    public void Select(string key)
    {
        _prefsOpen = false;
        if (Ws.Select(0, key) is null) { SyncLibrary(); Ws.Select(0, key); } // a machine made a moment ago is not in the model yet
        SaveWorkspace();
        Refresh();
    }

    /// <summary>Selects the machine in row <paramref name="n"/>, 1 to 9, and says so; the keyboard stays where it was.</summary>
    void SelectRow(int n)
    {
        if (!IsLibrary) return;
        var guest = InGuest();
        if (Ws.SelectIndex(0, (uint)n) is null) return;
        Shown();
        if (guest) FocusGuest();
    }

    /// <summary>Selects the next or previous running machine.</summary>
    void StepMachine(int delta)
    {
        if (!IsLibrary) return;
        var guest = InGuest();
        if (Ws.Step(0, delta) is null) return;
        Shown();
        if (guest) FocusGuest();
    }

    /// <summary>After a switch made by a shortcut: save it, show it and announce it.</summary>
    void Shown()
    {
        _prefsOpen = false;
        SaveWorkspace();
        Refresh();
        if (SelectedKey is { } k) Announce(OrigamiFfiMethods.OrigamiShowing(NameOf(k), Enum.Parse<OrigamiShownState>(_core.Row(k).State.ToString())), "workspace.showing", polite: true);
    }

    bool InGuest() => Display.HasFocus || ConsoleStageForTest?.Use.Focused == true;

    /// <summary>Gives the machine on show the keyboard once its picture or console is placed. A machine with neither leaves the keys in the
    /// list, where the next shortcut still works.</summary>
    void FocusGuest() => _ui.TryEnqueue(DispatcherQueuePriority.Low, () =>
    {
        if (Display.Attached) Display.FocusDisplay();
        else if (_views.GetValueOrDefault(_stageKey ?? "") is { } console) console.FocusWhenReady();
        else if (IsLibrary) FocusLibrary();
    });

    bool InSidebar() => Pane.Visibility == Visibility.Visible && FocusManager.GetFocusedElement(Root.XamlRoot) is DependencyObject d && Within(d, Pane);

    static bool Within(DependencyObject d, DependencyObject ancestor)
    {
        for (var o = d; o is not null; o = VisualTreeHelper.GetParent(o)) if (ReferenceEquals(o, ancestor)) return true;
        return false;
    }

    readonly TextBlock _probe = new() { FontWeight = Microsoft.UI.Text.FontWeights.SemiBold };

    double NameWidth(string text)
    {
        _probe.Text = text;
        _probe.Measure(new Windows.Foundation.Size(double.PositiveInfinity, double.PositiveInfinity));
        return _probe.DesiredSize.Width;
    }

    /// <summary>WinUI trims only the end of a name; the middle is cut here, so "Octane2 desk…2" cannot hide which machine it is.</summary>
    void TrimName(RowParts r)
    {
        var available = r.Row.ActualWidth - Tokens.Size.ArtSidebar - r.Row.ColumnSpacing;
        if (available <= 0) return;
        var fit = MiddleTrim.Fit(r.FullName, available, NameWidth);
        if (r.Name.Text != fit) r.Name.Text = fit;
    }

    void BuildLibrary()
    {
        LibraryStills = 0;
        foreach (var m in _core.Machines())
        {
            FrameworkElement glyph = new Border { Width = 6, Height = Tokens.Size.ArtSidebar, CornerRadius = new CornerRadius(3), Background = new SolidColorBrush(ChassisOf(m)) };
            if (StillOf(m) is { } still && RowArt(still.Id) is { } img)
            {
                // The 34 pt treated still, shown as it is: no badge, whatever the machine's review status.
                var pic = new Image { Width = Tokens.Size.ArtSidebar, Height = Tokens.Size.ArtSidebar, Source = img };
                _rowStills.Add((pic, still.Id));
                glyph = pic;
                LibraryStills++;
            }
            var name = new TextBlock { Text = m.Name, FontWeight = Microsoft.UI.Text.FontWeights.SemiBold, TextWrapping = TextWrapping.NoWrap };
            var dotHost = new ContentControl { VerticalAlignment = VerticalAlignment.Center, IsTabStop = false };
            var line = new TextBlock { Style = (Style)Application.Current.Resources["CaptionTextBlockStyle"], Foreground = Ui.Secondary, TextTrimming = TextTrimming.CharacterEllipsis };
            var text = new StackPanel { Spacing = 2, VerticalAlignment = VerticalAlignment.Center,
                Children = { name, new StackPanel { Orientation = Orientation.Horizontal, Spacing = 6, Children = { dotHost, line } } } };
            var row = new Grid { ColumnSpacing = 10, ColumnDefinitions = { new ColumnDefinition { Width = GridLength.Auto }, new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) }, new ColumnDefinition { Width = GridLength.Auto } } };
            // The mark at the trailing edge says the machine is in a window of its own; the row's description says it too.
            var mark = new FontIcon { Glyph = "\uE8A7", FontSize = 14, Foreground = Ui.Secondary, VerticalAlignment = VerticalAlignment.Center, Visibility = Visibility.Collapsed };
            AutomationProperties.SetAccessibilityView(mark, Microsoft.UI.Xaml.Automation.Peers.AccessibilityView.Raw);
            var art = new Border { Width = Tokens.Size.ArtSidebar, Height = Tokens.Size.ArtSidebar, Child = glyph };
            row.Children.Add(art);
            Grid.SetColumn(text, 1);
            row.Children.Add(text);
            Grid.SetColumn(mark, 2);
            row.Children.Add(mark);
            var item = new ListViewItem { Content = row, Tag = m.Key };
            AutomationProperties.SetAutomationId(item, "library." + m.Key);
            AutomationProperties.SetName(item, m.Name);
            var parts = new RowParts(item, row, name, line, dotHost, text, mark, m.Name);
            _rows[m.Key] = parts;
            row.SizeChanged += (_, _) => TrimName(parts);
            text.Visibility = _paneOpen ? Visibility.Visible : Visibility.Collapsed;
            var menu = new MenuFlyout();
            var openWindow = new MenuFlyoutItem { Text = Ui.T(OrigamiUiString.OpenInNewWindow) };
            AutomationProperties.SetAutomationId(openWindow, "row.openwindow");
            openWindow.Click += (_, _) => OpenInNewWindow(m.Key);
            var show = new MenuFlyoutItem { Text = OrigamiFfiMethods.OrigamiShowInLabel(OrigamiPlatform.Windows) };
            show.Click += (_, _) => ShowMachineInExplorer(m.Key);
            var remove = new MenuFlyoutItem { Text = _commands.FirstOrDefault(c => c.Id == "machine.remove")?.Title ?? "", KeyboardAcceleratorTextOverride = "Delete" };
            AutomationProperties.SetAutomationId(remove, "row.remove");
            remove.Click += (_, _) => _ = RemoveAsync(m.Key);
            menu.Opening += (_, _) => remove.IsEnabled = CommandOn("machine.remove", _core.Status(m.Key).State, m.Key);
            var diagnostics = new MenuFlyoutItem { Text = Ui.T(OrigamiUiString.Diagnostics) };
            AutomationProperties.SetAutomationId(diagnostics, "row.diagnostics");
            diagnostics.Click += (_, _) => { Select(m.Key); Invoke("window.diagnostics"); };
            menu.Items.Add(openWindow); menu.Items.Add(show); menu.Items.Add(diagnostics); menu.Items.Add(remove);
            item.ContextFlyout = menu;
            Library.Items.Add(item);
        }
        RefreshRows();
    }

    /// <summary>Each row's name, state dot and second line, as the core words them; only rows whose words changed are touched.</summary>
    void RefreshRows()
    {
        foreach (var (key, r) in _rows)
        {
            var info = _core.Row(key);
            var own = Ws.WindowOf(key) is not null;
            var description = own ? OrigamiFfiMethods.OrigamiRowInOwnWindow(info.Description) : info.Description;
            var sig = info.Word + "|" + info.Line + "|" + info.LineTone + "|" + description + "|" + _paneOpen;
            if (_rowSigs.GetValueOrDefault(key) == sig) continue;
            _rowSigs[key] = sig;
            r.Mark.Visibility = own && _paneOpen ? Visibility.Visible : Visibility.Collapsed;
            r.Line.Text = info.Line;
            r.DotHost.Visibility = info.LineTone == Tone.None ? Visibility.Collapsed : Visibility.Visible;
            if (info.LineTone == Tone.None) r.DotHost.Content = null;
            else if (!_rowTone.TryGetValue(key, out var was) || was != info.LineTone || r.DotHost.Content is null) r.DotHost.Content = Ui.Dot(info.LineTone);
            _rowTone[key] = info.LineTone;
            AutomationProperties.SetName(r.Item, description);
            ToolTipService.SetToolTip(r.Item, description);
            TrimName(r);
        }
    }

    /// <summary>The pane open shows machines and their words; closed it is a rail of pictures with the toggle at its top.</summary>
    void SetPane(bool open)
    {
        _paneOpen = open;
        LibraryColumn.Width = new GridLength(open ? 260 : 52);
        LibraryHeading.Visibility = NewMachineText.Visibility = open ? Visibility.Visible : Visibility.Collapsed;
        foreach (var r in _rows.Values) r.Text.Visibility = open ? Visibility.Visible : Visibility.Collapsed;
        NewMachineButton.HorizontalContentAlignment = open ? HorizontalAlignment.Left : HorizontalAlignment.Center;
        Ws.SetSidebarShown(open);
        RefreshRows();
    }

    // ---- machine windows ----------------------------------------------------------------------

    public IReadOnlyList<string> RowMenuTexts(string key) =>
        Library.Items.OfType<ListViewItem>().First(i => (string?)i.Tag == key).ContextFlyout is MenuFlyout f ? f.Items.OfType<MenuFlyoutItem>().Select(i => i.Text).ToList() : new List<string>();

    ListViewItem? RowFor(string key) => Library.Items.OfType<ListViewItem>().FirstOrDefault(i => (string?)i.Tag == key);

    void ShowMachineInExplorer(string key)
    {
        var dir = key.StartsWith(@"\\?\") ? key[4..] : key;
        if (Directory.Exists(dir)) System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo("explorer.exe", $"\"{dir}\"") { UseShellExecute = true });
    }

    /// <summary>Gives a machine a window of its own, or raises the one it has. The picture and the keyboard can be in one place only, so
    /// this window lets go of the machine first; the library window then shows the machine selected before it.</summary>
    public void OpenInNewWindow(string key)
    {
        if (Ws.OpenInNewWindow(key) is not { } opened) return;
        if (!opened.Created) { Raise(opened.Window); return; }
        LibraryWindow.Detach();
        OpenMachineWindow(opened.Window);
        LibraryWindow.SaveWorkspace();
        RefreshWindows();
    }

    MainWindow OpenMachineWindow(uint id)
    {
        var w = new MainWindow(_core, _store, id);
        w.Activate();
        w.SizeToDips(1100, 780);
        return w;
    }

    static void Raise(uint id)
    {
        if (!s_windows.TryGetValue(id, out var w)) return;
        w.Activate();
        Win.Foreground(w.Hwnd);
    }

    static void RefreshWindows() { foreach (var w in s_windows.Values.ToList()) w.Refresh(); }

    /// <summary>Shows a machine: raises its window, or selects it in the library window.</summary>
    public void ShowMachine(string key)
    {
        if (Ws.WindowOf(key) is { } id) { Raise(id); return; }
        var lib = LibraryWindow;
        lib._prefsOpen = false;
        Ws.Select(0, key);
        lib.SaveWorkspace();
        lib.Activate();
        lib.Refresh();
    }

    static void CloseMachineWindow(uint id)
    {
        if (s_windows.TryGetValue(id, out var w) && !w.IsLibrary) w.CloseWithoutAsking();
    }

    void CloseWithoutAsking()
    {
        _closeApproved = _closed = true;
        Display.Detach(); // the view goes before the window it draws into
        if (!s_quitting) Ws.CloseWindow(_wid);
        Close();
    }

    /// <summary>Closes this machine window and shows the machine in the library window again, without a question: the machine keeps running.</summary>
    public void BringBack()
    {
        if (IsLibrary) return;
        var key = SelectedKey;
        CloseWithoutAsking();
        if (key is not null) ShowMachine(key);
    }

    /// <summary>Closing a machine window never stops anything silently: a machine that is up asks Keep running, Power off or Cancel.</summary>
    async Task CloseMachineWindowAsync()
    {
        if (_quitting) return;
        _quitting = true;
        try
        {
            var key = SelectedKey;
            var m = key is null ? null : _core.Machines().FirstOrDefault(x => x.Key == key);
            if (key is not null && _installs.GetValueOrDefault(key) is { } install && InstallRunning(install))
            {
                if (!await ConfirmStopInstallsAsync(window: true)) return;
                await install.StopAndCloseAsync();
                m = _core.Machines().FirstOrDefault(x => x.Key == key);
            }
            if (m is not null && IsUp(m.State))
            {
                var answer = await AskAsync(new OrigamiAlertKind.CloseWindow(m.Name));
                if (answer is null or { Role: ButtonRole.Cancel }) return;
                if (answer.Role == ButtonRole.Destructive && !await StopClean(m))
                {
                    _ = AskAsync(new OrigamiAlertKind.PowerOffFailed(new[] { m.Name })); // the window stays; Force quit is on offer
                    return;
                }
            }
            CloseWithoutAsking();
        }
        finally { _quitting = false; }
    }

    /// <summary>The window is gone: its machine goes back to the list, unselected unless the library showed its page.</summary>
    void OnClosed()
    {
        _closed = true;
        _recheck?.Stop();
        if (_onEvent is not null) _core.Events -= _onEvent;
        foreach (var v in _views.Values.ToList()) { (v.Parent as Panel)?.Children.Remove(v); v.Dispose(); }
        _views.Clear();
        foreach (var (key, term) in _terminals.ToList()) if (!_consoles.ContainsKey(key)) term.Dispose();
        s_windows.Remove(_wid);
        if (IsLibrary || s_quitting) return;
        Ws.CloseWindow(_wid);
        if (s_windows.ContainsKey(0)) { LibraryWindow.SaveWorkspace(); RefreshWindows(); }
    }

    /// <summary>The screen position of a library row's centre, for a real click in a self-test.</summary>
    public (int X, int Y)? RowScreenPoint(string key)
    {
        if (RowFor(key) is not { } it) return null;
        var s = Root.XamlRoot.RasterizationScale;
        var p = it.TransformToVisual(null).TransformPoint(new Windows.Foundation.Point(it.ActualWidth / 2, it.ActualHeight / 2));
        var pt = new Win32.POINT { X = (int)(p.X * s), Y = (int)(p.Y * s) };
        Win32.ClientToScreen(Hwnd, ref pt);
        return (pt.X, pt.Y);
    }

    /// <summary>The core's cards (Memory, Model, System, and Nodes where several) as fixed-size cards with a fixed icon box, centred as a group.</summary>
    string _cardsFor = "";
    public string CardsText => string.Join(" | ", Cards.Children.OfType<Border>().Select(b => ((StackPanel)b.Child).Children.OfType<TextBlock>().Select(t => t.Text).Aggregate((a, c) => a + " " + c)));

    void BuildCards(MachineSummary m)
    {
        var cards = m.Cards ?? new List<SummaryCard>();
        var sig = $"{m.Key}|{string.Join(",", cards.Select(c => c.Title + c.Value))}";
        if (sig == _cardsFor) return; // rebuilt only when the summary changes
        _cardsFor = sig;
        Cards.Children.Clear();
        foreach (var (glyph, value, label) in cards.Select(c => (c.Title == "Memory" ? "\uE950" : c.Title == "Nodes" ? "\uE80F" : c.Title == "System" ? "\uE8B7" : "\uE9D9", c.Value, c.Title)))
        {
            var icon = new Border { Width = 32, Height = 32, Child = new FontIcon { Glyph = glyph, FontSize = 20, HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Center } };
            var body = new StackPanel
            {
                Spacing = 4, HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Center,
                Children = { icon, new TextBlock { Text = value, FontWeight = Microsoft.UI.Text.FontWeights.SemiBold, TextAlignment = TextAlignment.Center, TextTrimming = TextTrimming.CharacterEllipsis, MaxWidth = 120 }, new TextBlock { Text = label, Style = (Style)Application.Current.Resources["CaptionTextBlockStyle"], Foreground = Ui.Secondary, TextAlignment = TextAlignment.Center } },
            };
            Cards.Children.Add(new Border
            {
                Width = Tokens.Size.CardW, Height = Tokens.Size.CardH, CornerRadius = new CornerRadius(Tokens.Radius.Card), Child = body,
                Background = Ui.CardFill, BorderThickness = new Thickness(1), BorderBrush = Ui.CardStroke,
            });
        }
    }

    // ---- the state card: what the machine page says in place of a picture ------------------------

    /// <summary>The buttons on the state card, for the self-test.</summary>
    public IReadOnlyList<CardActionKind> CardKindsForTest => CardHost.Children.OfType<StackPanel>().SelectMany(p => p.Children.OfType<Button>()).Select(b => (CardActionKind)b.Tag).ToList();
    public string CardTitleForTest => CardHost.Children.OfType<TextBlock>().FirstOrDefault()?.Text ?? "";
    public string CardBodyForTest => string.Join(" ", CardHost.Children.OfType<TextBlock>().Skip(1).Select(t => t.Text));
    /// <summary>The detail behind Show details, once the card has it.</summary>
    public string? CardDetailsForTest => CardHost.Children.OfType<Expander>().FirstOrDefault() is { Content: StackPanel p } ? p.Children.OfType<TextBlock>().FirstOrDefault()?.Text : null;
    public bool CardShowsForTest => CardHost.Visibility == Visibility.Visible && CardHost.Children.Count > 0;
    string _cardSig = "";

    void FillCard(string key, string name, CardInfo? card, bool busy)
    {
        var failed = _upgradeFailed.GetValueOrDefault(key);
        var sig = key + "|" + busy + "|" + failed?.Message + "|" + (card is null ? "" : card.Title + card.Body + card.Details + string.Join(",", card.Actions.Select(a => a.Kind + a.Label)));
        if (sig == _cardSig && CardHost.Children.Count > 0) return; // a refresh must not rebuild a card the person has open
        _cardSig = sig;
        CardHost.Children.Clear();
        CardHost.Visibility = card is null ? Visibility.Collapsed : Visibility.Visible;
        if (card is null) return;
        var caption = (Style)Application.Current.Resources["BodyTextBlockStyle"];
        if (card.Title.Length > 0)
            CardHost.Children.Add(new TextBlock { Text = card.Title, Style = (Style)Application.Current.Resources["SubtitleTextBlockStyle"], TextAlignment = TextAlignment.Center, TextWrapping = TextWrapping.Wrap, HorizontalAlignment = HorizontalAlignment.Center });
        if (card.Body.Length > 0)
            CardHost.Children.Add(new TextBlock { Text = card.Body, Style = caption, Foreground = Ui.Secondary, TextAlignment = TextAlignment.Center, TextWrapping = TextWrapping.Wrap, MaxWidth = 440, HorizontalAlignment = HorizontalAlignment.Center });
        if (failed is not null)
        {
            var bar = new InfoBar { IsOpen = true, IsClosable = false, Severity = InfoBarSeverity.Error, Message = failed.Message, MaxWidth = 440 };
            AutomationProperties.SetAutomationId(bar, "upgrade.error");
            if (failed.Fix == ErrorFix.ChooseFirmware && _core.FixLabel(failed) is { } fix)
            {
                var pick = new Button { Content = fix };
                pick.Click += (_, _) => _ = ChooseFirmwareAsync(key);
                bar.ActionButton = pick;
            }
            CardHost.Children.Add(bar);
        }
        if (card.Details is { Length: > 0 } details)
        {
            var text = new TextBlock { Text = details, FontFamily = new FontFamily("Cascadia Mono, Consolas"), IsTextSelectionEnabled = true, TextWrapping = TextWrapping.Wrap };
            var copy = new Button { Content = Ui.T(OrigamiUiString.Copy) };
            copy.Click += (_, _) =>
            {
                var pkg = new Windows.ApplicationModel.DataTransfer.DataPackage();
                pkg.SetText(details);
                Windows.ApplicationModel.DataTransfer.Clipboard.SetContent(pkg);
            };
            var expander = new Expander { Header = Ui.T(OrigamiUiString.ShowDetails), MaxWidth = 440, HorizontalAlignment = HorizontalAlignment.Stretch, HorizontalContentAlignment = HorizontalAlignment.Stretch,
                Content = new StackPanel { Spacing = 8, Children = { text, copy } } };
            AutomationProperties.SetAutomationId(expander, "card.details");
            CardHost.Children.Add(expander);
        }
        if (card.Actions.Count > 0 || busy)
        {
            var row = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, HorizontalAlignment = HorizontalAlignment.Center };
            for (var i = 0; i < card.Actions.Count; i++)
            {
                var a = card.Actions[i];
                var b = new Button { Content = a.Label, Tag = a.Kind, IsEnabled = !busy };
                if (i == 0) b.Style = (Style)Application.Current.Resources["AccentButtonStyle"];
                AutomationProperties.SetAutomationId(b, "card." + a.Kind);
                b.Click += (_, _) => OnCardAction(key, a.Kind);
                row.Children.Add(b);
            }
            if (busy) row.Children.Add(new ProgressRing { Width = 20, Height = 20, IsActive = true });
            CardHost.Children.Add(row);
        }
    }

    /// <summary>A button on the state card does what the same command would.</summary>
    public void OnCardAction(string key, CardActionKind kind)
    {
        switch (kind)
        {
            case CardActionKind.OpenConsole: Choose(key, StageSurface.Console); break;
            case CardActionKind.PowerOff: Invoke("machine.stop"); break;
            case CardActionKind.Reconnect: case CardActionKind.TryAgain: Invoke("machine.start"); break;
            case CardActionKind.Resume: Invoke("machine.resume"); break;
            case CardActionKind.Upgrade: RunUpgrade(); break;
            case CardActionKind.ShowInFolder: ShowMachineInExplorer(key); break;
            case CardActionKind.OpenSettings: Invoke("machine.settings"); break;
            case CardActionKind.ChooseFirmware: _ = ChooseFirmwareAsync(key); break;
            case CardActionKind.ChooseDisk: _ = RunAsync(() => MachineSettingsAsync(key, "Drives")); break;
        }
    }

    /// <summary>Presses a button on the state card, through its automation pattern, for the self-test.</summary>
    public void PressCardForTest(CardActionKind kind)
    {
        var b = CardHost.Children.OfType<StackPanel>().SelectMany(p => p.Children.OfType<Button>()).First(x => (CardActionKind)x.Tag == kind);
        new Microsoft.UI.Xaml.Automation.Peers.ButtonAutomationPeer(b).Invoke();
    }

    // ---- the command bar and the shortcuts ---------------------------------------------------

    /// <summary>Commands only this app has; the core's table has no preferences or pointer-mode commands.</summary>
    static readonly CommandInfo[] AppOnly =
    {
        new("machine.pointer-mode", "Toggle Follow / Capture", "Ctrl+Shift+M"),
        new("app.preferences", "Preferences", "Ctrl+,"),
        new("app.about", "About Origami", null),
    };

    readonly List<CommandInfo> _commands = new();
    readonly Dictionary<string, string?> _shortcuts = new();
    MenuFlyoutItem _pauseItem = null!;
    MenuFlyoutItem _muteItem = null!;

    /// <summary>The label of the Pause entry in the Power off flyout, which reads Resume while the machine is paused.</summary>
    public string PauseLabelForTest => _pauseItem.Text;

    /// <summary>Words and clicks for the command bar: titles and tooltips come from the core's table, so no app writes its own.</summary>
    void BuildToolbar()
    {
        // Follow my mouse is machine.pointer-mode here, one toggle for Follow and Capture.
        _commands.AddRange(_core.Commands().Where(c => c.Id != "machine.follow-mouse"));
        _commands.AddRange(AppOnly);
        string Title(string id) => _commands.First(c => c.Id == id).Title;
        void Tip(DependencyObject o, string id) => ToolTipService.SetToolTip(o, Ui.Tooltip(id));

        StartButton.Label = Title("machine.start"); StartButton.Click += (_, _) => Invoke(_cancelMode ? "machine.cancel-start" : "machine.start"); Tip(StartButton, "machine.start");
        PowerLabel.Text = Title("machine.stop"); PowerSplit.Click += (_, _) => Invoke("machine.stop"); Tip(PowerSplit, "machine.stop");
        _pauseItem = new MenuFlyoutItem { Text = Title("machine.pause") };
        AutomationProperties.SetAutomationId(_pauseItem, "cmd.pause");
        _pauseItem.Click += (_, _) => Invoke("machine.pause");
        _muteItem = new MenuFlyoutItem { Text = Title("machine.mute") };
        AutomationProperties.SetAutomationId(_muteItem, "cmd.mute");
        _muteItem.Click += (_, _) => Invoke("machine.mute");
        var reset = new MenuFlyoutItem { Text = Title("machine.reset") };
        AutomationProperties.SetAutomationId(reset, "cmd.reset");
        reset.Click += (_, _) => Invoke("machine.reset");
        var force = new MenuFlyoutItem { Text = Title("machine.force-quit") };
        AutomationProperties.SetAutomationId(force, "cmd.forcequit");
        force.Click += (_, _) => Invoke("machine.force-quit");
        Tip(_pauseItem, "machine.pause"); Tip(_muteItem, "machine.mute"); Tip(reset, "machine.reset"); Tip(force, "machine.force-quit");
        PowerMenu.Items.Add(_pauseItem); PowerMenu.Items.Add(_muteItem); PowerMenu.Items.Add(reset); PowerMenu.Items.Add(force);

        ConsoleButton.Label = Ui.T(OrigamiUiString.Console); ConsoleButton.Click += (_, _) => { Invoke("view.console"); Refresh(); }; Tip(ConsoleButton, "view.console");
        ConsolePanelButton.Label = Title("view.console-panel"); ConsolePanelButton.Click += (_, _) => Invoke("view.console-panel"); Tip(ConsolePanelButton, "view.console-panel");
        OpenWindowButton.Label = Title("window.open-in-new-window"); OpenWindowButton.Click += (_, _) => Invoke("window.open-in-new-window"); Tip(OpenWindowButton, "window.open-in-new-window");
        ConsoleWindowButton.Label = Title("window.console"); ConsoleWindowButton.Click += (_, _) => Invoke("window.console"); Tip(ConsoleWindowButton, "window.console");
        PointerButton.Label = Title("machine.capture-mouse"); PointerButton.Click += (_, _) => Invoke("machine.capture-mouse"); Tip(PointerButton, "machine.capture-mouse");
        SettingsButton.Label = Title("machine.settings"); SettingsButton.Click += (_, _) => Invoke("machine.settings"); Tip(SettingsButton, "machine.settings");
        CpuButton.Label = Title("view.cpu-load");
        Tip(CpuButton, "view.cpu-load");
        CpuButton.Click += (_, _) => SetCpuPanel(CpuButton.IsChecked == true);
        DiagnosticsButton.Label = Title("window.diagnostics"); DiagnosticsButton.Click += (_, _) => Invoke("window.diagnostics"); Tip(DiagnosticsButton, "window.diagnostics");
        ScreenshotButton.Label = Title("machine.screenshot"); ScreenshotButton.Click += (_, _) => Invoke("machine.screenshot"); Tip(ScreenshotButton, "machine.screenshot");
        InstallButton.Label = Title("machine.install-irix"); InstallButton.Click += (_, _) => Invoke("machine.install-irix"); Tip(InstallButton, "machine.install-irix");
        ShortcutsButton.Label = Title("view.shortcuts"); ShortcutsButton.Click += (_, _) => Invoke("view.shortcuts"); Tip(ShortcutsButton, "view.shortcuts");
        PreferencesButton.Label = Ui.T(OrigamiUiString.Preferences); PreferencesButton.Click += (_, _) => Invoke("app.preferences");
        ToolTipService.SetToolTip(PreferencesButton, Ui.T(OrigamiUiString.Preferences));
        AboutButton.Label = Ui.T(OrigamiUiString.AboutOrigami); AboutButton.Click += (_, _) => Invoke("app.about");
        ToolTipService.SetToolTip(AboutButton, Ui.T(OrigamiUiString.AboutOrigami));
        _toastTimer = _ui.CreateTimer();
        _toastTimer.IsRepeating = false;
        _toastTimer.Tick += (_, _) => { ToastTicks++; HideToast(); };
    }

    DispatcherQueueTimer _toastTimer = null!;

    /// <summary>Accelerators live on the window, not on a control: a disabled control's accelerator never fires, and Pause and Resume
    /// share one (Invoke turns Pause into Resume while paused). A bare key such as Delete belongs to the library instead.</summary>
    void BuildAccelerators()
    {
        var taken = new HashSet<(bool, bool, bool, string)>();
        foreach (var c in _commands)
        {
            _shortcuts[c.Id] = c.WindowsAccelerator;
            if (!Accelerator.TryParse(c.WindowsAccelerator, out var a) || a.VirtualKey == 0 || a.IsBare || (a.Alt && a.Key == "F4")) continue;
            if (!taken.Add((a.Ctrl, a.Shift, a.Alt, a.Key))) continue;
            var mods = (a.Ctrl ? Windows.System.VirtualKeyModifiers.Control : 0)
                     | (a.Shift ? Windows.System.VirtualKeyModifiers.Shift : 0)
                     | (a.Alt ? Windows.System.VirtualKeyModifiers.Menu : 0);
            var acc = new KeyboardAccelerator { Key = (Windows.System.VirtualKey)a.VirtualKey, Modifiers = mods };
            var cmd = c.Id;
            acc.Invoked += (_, e) => { Invoke(cmd); e.Handled = true; };
            Root.KeyboardAccelerators.Add(acc);
        }
        // The core has one row for the nine digits; each is bound here. Ctrl+Shift keeps bare Ctrl digits for the guest.
        for (var n = 1; n <= 9; n++)
        {
            var row = n;
            var acc = new KeyboardAccelerator { Key = (Windows.System.VirtualKey)(0x30 + n), Modifiers = Windows.System.VirtualKeyModifiers.Control | Windows.System.VirtualKeyModifiers.Shift };
            acc.Invoked += (_, e) => { SelectRow(row); e.Handled = true; };
            Root.KeyboardAccelerators.Add(acc);
        }
    }

    // ---- commands ---------------------------------------------------------------------------

    /// <summary>Runs a command by table ID. The toolbar, shortcuts and tests all come here. The commands that end something ask the core's
    /// question first; <paramref name="confirmed"/> is for a caller that has already asked.</summary>
    public void Invoke(string id, bool confirmed = false)
    {
        var key = SelectedKey;
        MachineState? state = null;
        if (key != null) state = _core.Status(key).State;
        // The core gives Pause and Resume one shortcut and enables only one of them: pressing it toggles.
        if (id == "machine.pause" && state == MachineState.Paused) id = "machine.resume";
        // A machine that is down but cannot start says why, in the core's words.
        if (id == "machine.start" && key != null && _core.CommandEnabled(id, state) && _core.StartProblem(key) is { } why)
        {
            Say(why, severity: InfoBarSeverity.Error);
            return;
        }
        if (!CommandOn(id, state, key)) return;
        switch (id)
        {
            case "machine.start" when key != null: _ = StartAsync(key); break;
            case "machine.cancel-start" when key != null: _starts.GetValueOrDefault(key)?.Cancel(); break;
            case "machine.stop" when key != null: _ = RunConfirmedAsync(new OrigamiAlertKind.PowerOff(NameOf(key)), confirmed, () => _core.PowerOffAsync(key)); break;
            case "machine.force-quit" when key != null: _ = RunConfirmedAsync(new OrigamiAlertKind.ForceQuit(NameOf(key)), confirmed, () => _core.ForceQuitAsync(key)); break;
            case "machine.reset" when key != null: _ = RunConfirmedAsync(new OrigamiAlertKind.Reset(NameOf(key)), confirmed, () => _core.ControlAsync(key, MachineControl.Reset)); break;
            case "machine.pause" when key != null: _ = RunAsync(() => _core.ControlAsync(key, MachineControl.Pause)); break;
            case "machine.resume" when key != null: _ = RunAsync(() => _core.ControlAsync(key, MachineControl.Resume)); break;
            case "machine.mute" when key != null: _ = MuteAsync(key); break;
            case "machine.release-keys" when key != null: Display.LoseFocus(); break;
            case "machine.screenshot" when key != null: _ = ScreenshotAsync(key); break;
            case "machine.settings" when key != null && !_dialogOpen: _ = RunAsync(() => MachineSettingsAsync(key)); break;
            case "machine.install-irix" when key != null: OpenInstall(key); break;
            case "machine.remove" when key != null: _ = RemoveAsync(key, confirmed); break;
            case "machine.eject-cd" when key != null: _ = RunAsync(() => EjectAsync(key)); break;
            case "app.preferences": _prefsOpen = true; Settings.Load(_settings); Refresh(); break; // load once: a refresh must not reset unsaved edits
            case "machine.capture-mouse" or "machine.pointer-mode" when key != null:
                {
                    var next = Display.Mode == PointerMode.Follow ? PointerMode.Capture : PointerMode.Follow;
                    _settings.PointerModeByMachine[key] = next;
                    _store.Save(_settings);
                    Display.Mode = next;
                    break;
                }
            case "window.library": if (IsLibrary) SetPane(!_paneOpen); else Raise(0); break;
            case "window.next-machine": StepMachine(1); break;
            case "window.previous-machine": StepMachine(-1); break;
            case "window.open-in-new-window" when key != null: OpenInNewWindow(key); break;
            case "view.shortcuts" when !_dialogOpen: _ = RunAsync(ShortcutsAsync); break;
            case "view.console" when key != null: ToggleConsole(key); break;
            case "view.console-panel" when key != null && _core.Stage(key) is { HasScreen: true }: SetPanel(key, !_settings.PanelFor(key)); break;
            case "window.console" when key != null: OpenConsole(key); break;
            case "machine.new" when !_dialogOpen: _ = RunAsync(NewMachineAsync); break;
            case "window.diagnostics": OpenDiagnostics(); break;
            case "view.fit": LastViewCommand = id; Say(OrigamiFfiMethods.OrigamiToast(new OrigamiToastKind.PictureSize(Ui.T(OrigamiUiString.Fit)), OrigamiPlatform.Windows).Text); break; // it always does
            case "view.scale-1x": LastViewCommand = id; SizeWindowForPicture(1, "scale 1x"); break;
            case "view.scale-2x": LastViewCommand = id; SizeWindowForPicture(2, "scale 2x"); break;
            case "view.actual-size": LastViewCommand = id; SizeWindowForPicture(1 / Root.XamlRoot.RasterizationScale, "actual size"); break;
            case "app.about": OpenAbout(); break;
            case "app.quit": Win.RequestClose(LibraryWindow.Hwnd); break;
        }
    }

    /// <summary>Opens the machine's Settings on a page, for the self-test.</summary>
    public void OpenSettingsForTest(string? page) { if (SelectedKey is { } k && !_dialogOpen) _ = RunAsync(() => MachineSettingsAsync(k, page)); }
    /// <summary>Rounded text containers in the library: the capsules the new rows must not have.</summary>
    public int RowCapsulesForTest => Descend(Library).OfType<Border>().Count(b => b.CornerRadius.TopLeft >= 8 && b.Child is TextBlock);
    /// <summary>The Diagnostics and About buttons on the empty page, the way in with no machine selected.</summary>
    public bool EmptyRoutesVisibleForTest => EmptyPanel.Visibility == Visibility.Visible && EmptyDiagnostics.IsEnabled && EmptyAbout.IsEnabled;
    /// <summary>Presses one of them as a click does, through its automation peer.</summary>
    public void PressEmptyForTest(bool about) =>
        ((Microsoft.UI.Xaml.Automation.Provider.IInvokeProvider)new Microsoft.UI.Xaml.Automation.Peers.ButtonAutomationPeer(about ? EmptyAbout : EmptyDiagnostics)
            .GetPattern(Microsoft.UI.Xaml.Automation.Peers.PatternInterface.Invoke)).Invoke();
    /// <summary>Presses the Diagnostics item of a row's context menu, through its automation peer.</summary>
    public void PressRowDiagnosticsForTest(string key)
    {
        var flyout = (MenuFlyout)Library.Items.OfType<ListViewItem>().First(i => (string?)i.Tag == key).ContextFlyout;
        var item = flyout.Items.OfType<MenuFlyoutItem>().First(i => AutomationProperties.GetAutomationId(i) == "row.diagnostics");
        ((Microsoft.UI.Xaml.Automation.Provider.IInvokeProvider)new Microsoft.UI.Xaml.Automation.Peers.MenuFlyoutItemAutomationPeer(item)
            .GetPattern(Microsoft.UI.Xaml.Automation.Peers.PatternInterface.Invoke)).Invoke();
    }
    public bool PictureWindowVisibleForTest => Display.WindowVisible;

    // ---- self-test hooks for the sidebar and the machine windows ----
    public bool NoTabWidgetsForTest => !Descend(Root).Any(e => e is TabView or TabViewItem);
    public bool SidebarFocusedForTest => InSidebar();
    public bool SidebarShownForTest => Pane.Visibility == Visibility.Visible;
    public string WorkspaceStateForTest => _settings.WorkspaceState;
    public bool RowMarkForTest(string key) => _rows.GetValueOrDefault(key)?.Mark.Visibility == Visibility.Visible;
    public bool OwnWindowPageForTest => OwnWindowPanel.Visibility == Visibility.Visible;
    public string OwnWindowTitleForTest => OwnWindowTitle.Text;
    public string[] OwnWindowButtonsForTest => new[] { (string)OwnWindowShow.Content, (string)OwnWindowBring.Content };
    public Button OwnWindowBringForTest => OwnWindowBring;
    public double StatusBarHeightForTest => StatusBar.ActualHeight;
    public void RequestCloseForTest() => _ = CloseMachineWindowAsync();
    public void CloseWithoutAskingForTest() => CloseWithoutAsking();

    public PointerMode PointerModeFor(string key) => _settings.ModeFor(key);

    public void SetPointerMode(string key, PointerMode mode)
    {
        _settings.PointerModeByMachine[key] = mode;
        _store.Save(_settings);
        if (key == SelectedKey) Display.Mode = mode;
    }

    string NameOf(string key) => _core.Machines().FirstOrDefault(m => m.Key == key)?.Name ?? "";

    /// <summary>The core's gate, Start only when the core finds no problem with it, and Install IRIX only on a machine that runs IRIX.</summary>
    bool CommandOn(string id, MachineState? state, string? key) =>
        _core.CommandEnabled(id, state) && (id != "machine.start" || key is null || _core.StartProblem(key) is null) && (id != "machine.install-irix" || _core.Machines().FirstOrDefault(m => m.Key == key)?.RunsIrix == true);

    /// <summary>Mutes the machine, or unmutes it if the core says it is muted.</summary>
    async Task MuteAsync(string key)
    {
        var mute = !_core.Status(key).HostAudioMuted;
        try { await _core.SetHostAudioMutedAsync(key, mute); }
        catch (Exception e) { Say(e.Message, severity: InfoBarSeverity.Error); return; }
        Refresh();
    }

    async Task RunAsync(Func<Task> f)
    {
        try { await f(); }
        catch (Exception e) { Say(e.Message, severity: InfoBarSeverity.Error); }
    }

    /// <summary>A start that failed leaves the core's reason on the machine's card; it needs no second telling.</summary>
    internal async Task StartAsync(string key, EngineChoice? on = null)
    {
        var cts = _starts[key] = new CancellationTokenSource();
        try { await _core.StartAsync(key, cts.Token, on); }
        catch (Exception e) { App.Log("start ended: " + e.Message); }
        _starts.Remove(key);
        Refresh();
    }

    bool _cancelMode;
    readonly Dictionary<string, CancellationTokenSource> _starts = new();

    /// <summary>Power off, Reset and Force quit lose the machine's unsaved work, so the core's question comes first, with Cancel the default.</summary>
    async Task RunConfirmedAsync(OrigamiAlertKind alert, bool confirmed, Func<Task> act)
    {
        if (!confirmed && (await AskAsync(alert))?.Role != ButtonRole.Destructive) return;
        await RunAsync(act);
    }

    // ---- dialogs: one at a time, above the screen -----------------------------------------------

    bool _dialogOpen; // one ContentDialog at a time
    readonly SemaphoreSlim _dialogs = new(1, 1);
    public Microsoft.UI.Xaml.XamlRoot XamlRootForTest => Root.XamlRoot;
    /// <summary>The dialog on show, for the self-test.</summary>
    public ContentDialog? OpenDialogForTest { get; private set; }

    /// <summary>Shows a dialog after any other has closed. The picture is a native child window that draws over all XAML, so it is hidden for as long as a dialog is up.</summary>
    public async Task<ContentDialogResult> ShowDialogAsync(ContentDialog dlg)
    {
        await _dialogs.WaitAsync();
        _dialogOpen = true;
        OpenDialogForTest = dlg;
        var hid = Display.Attached;
        if (hid) Display.Hide();
        try { return await dlg.ShowAsync(); }
        finally
        {
            _dialogOpen = false; OpenDialogForTest = null;
            if (hid) Display.Show();
            _dialogs.Release();
        }
    }

    /// <summary>The core's alert in a ContentDialog: its safe answer is the one Return picks, a destructive one is styled so, and Cancel is Escape.</summary>
    internal async Task<AlertButton?> AskAsync(OrigamiAlertKind kind)
    {
        var (alert, buttons) = Ui.Alert(kind);
        var layout = DialogLayout.Of(buttons);
        var dlg = new ContentDialog
        {
            XamlRoot = Root.XamlRoot, Title = alert.Title, CloseButtonText = layout.Close,
            Content = new TextBlock { Text = alert.Body, TextWrapping = TextWrapping.Wrap },
            DefaultButton = layout.Default switch { DialogLayout.PrimarySlot => ContentDialogButton.Primary, DialogLayout.SecondarySlot => ContentDialogButton.Secondary, _ => ContentDialogButton.Close },
        };
        if (layout.Primary is { } p) dlg.PrimaryButtonText = p;
        if (layout.Secondary is { } s) dlg.SecondaryButtonText = s;
        if (Ui.Destructive is { } bad)
        {
            if (layout.Destructive == DialogLayout.PrimarySlot) dlg.PrimaryButtonStyle = bad;
            else if (layout.Destructive == DialogLayout.SecondarySlot) dlg.SecondaryButtonStyle = bad;
        }
        var result = await ShowDialogAsync(dlg);
        var slot = result switch { ContentDialogResult.Primary => DialogLayout.PrimarySlot, ContentDialogResult.Secondary => DialogLayout.SecondarySlot, _ => DialogLayout.CloseSlot };
        return layout.Chosen(buttons, slot);
    }

    async Task MachineSettingsAsync(string key, string? page = null)
    {
        PathPicker.Hwnd = Hwnd;
        try { await MachineSettingsDialog.ShowAsync(this, _core, key, NameOf(key), page); }
        finally { Refresh(); }
    }

    async Task NewMachineAsync()
    {
        PathPicker.Hwnd = Hwnd;
        var made = await NewMachineDialog.ShowAsync(this, _core, _newMachinePreset);
        _newMachinePreset = null;
        if (made is not { } m) return;
        _prefsOpen = false;
        LibraryWindow.Reload();
        LibraryWindow.Select(m.Key);
        if (m.Install) OpenInstall(m.Key);
    }

    /// <summary>A disk image dropped on the library: New machine opens with it chosen.</summary>
    string? _newMachinePreset;

    async Task ShortcutsAsync()
    {
        var body = new StackPanel { Spacing = 16, Width = 440 };
        foreach (var g in OrigamiFfiMethods.OrigamiShortcutGroups(OrigamiPlatform.Windows))
        {
            body.Children.Add(new TextBlock { Text = g.Title, Style = (Style)Application.Current.Resources["BodyStrongTextBlockStyle"] });
            var grid = new Grid { RowSpacing = 6, ColumnDefinitions = { new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) }, new ColumnDefinition { Width = GridLength.Auto } } };
            var row = 0;
            foreach (var i in g.Items)
            {
                grid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
                var label = new TextBlock { Text = i.Label, TextWrapping = TextWrapping.Wrap };
                var keys = new TextBlock { Text = i.Keys, Foreground = Ui.Secondary, HorizontalAlignment = HorizontalAlignment.Right, Margin = new Thickness(16, 0, 0, 0) };
                Grid.SetRow(label, row); Grid.SetRow(keys, row); Grid.SetColumn(keys, 1);
                grid.Children.Add(label); grid.Children.Add(keys);
                row++;
            }
            body.Children.Add(grid);
        }
        var dlg = new ContentDialog
        {
            XamlRoot = Root.XamlRoot, Title = Ui.T(OrigamiUiString.KeyboardShortcuts), CloseButtonText = Ui.T(OrigamiUiString.Done),
            DefaultButton = ContentDialogButton.Close,
            Content = new ScrollViewer { Content = body, MaxHeight = 480 },
        };
        await ShowDialogAsync(dlg);
    }

    // ---- drag and drop -------------------------------------------------------------------------

    /// <summary>The kind of the first file in a drag, by the core's rules (extension and header).</summary>
    static async Task<(string Path, OrigamiDropKind Kind)?> DroppedAsync(Microsoft.UI.Xaml.DragEventArgs e)
    {
        if (!e.DataView.Contains(Windows.ApplicationModel.DataTransfer.StandardDataFormats.StorageItems)) return null;
        var items = await e.DataView.GetStorageItemsAsync();
        return items.FirstOrDefault(i => i.IsOfType(Windows.Storage.StorageItemTypes.File)) is { } f ? (f.Path, OrigamiFfiMethods.OrigamiClassifyDrop(f.Path)) : null;
    }

    /// <summary>A CD image over the page changes the CD, a disk image over the library starts a new machine from it; anything else is refused.</summary>
    async Task OverAsync(Microsoft.UI.Xaml.DragEventArgs e, OrigamiDropKind want)
    {
        var deferral = e.GetDeferral();
        try
        {
            var dropped = await DroppedAsync(e);
            var take = dropped is { } d && d.Kind == want && (want != OrigamiDropKind.CdImage || SelectedKey is not null);
            e.AcceptedOperation = take ? Windows.ApplicationModel.DataTransfer.DataPackageOperation.Copy : Windows.ApplicationModel.DataTransfer.DataPackageOperation.None;
            e.DragUIOverride.IsGlyphVisible = false;
            if (take)
            {
                var caption = OrigamiFfiMethods.OrigamiDropCaption(want);
                e.DragUIOverride.Caption = caption;
                DropText.Text = caption ?? "";
                DropHint.Visibility = Visibility.Visible;
            }
            else DropHint.Visibility = Visibility.Collapsed;
        }
        finally { deferral.Complete(); }
    }

    async Task DropAsync(Microsoft.UI.Xaml.DragEventArgs e, OrigamiDropKind want)
    {
        var deferral = e.GetDeferral();
        DropHint.Visibility = Visibility.Collapsed;
        try
        {
            if (await DroppedAsync(e) is not { } d || d.Kind != want) return;
            await DropFileAsync(d.Path, want);
        }
        finally { deferral.Complete(); }
    }

    /// <summary>What a dropped file does; the self-test calls it with a path, as a drag from Explorer cannot be scripted.</summary>
    internal async Task DropFileAsync(string path, OrigamiDropKind kind)
    {
        if (kind == OrigamiDropKind.DiskImage)
        {
            while (_dialogOpen) await Task.Delay(50); // a dialog still closing would swallow the command
            _newMachinePreset = path;
            Invoke("machine.new");
            return;
        }
        if (SelectedKey is not { } key) return;
        try
        {
            var s = await _core.SettingsAsync(key);
            if (s.Drives.FirstOrDefault(d => d.Kind == "cdrom") is { } cd) await _core.ChangeMediaAsync(key, cd.Name, path);
            else if (s.CdTarget is { } target) await _core.ApplyChangeAsync(key, new MachineChange.AttachCd(path, target));
        }
        catch (Exception ex) { Say(_core.ProblemOf(ex).Message, severity: InfoBarSeverity.Error); }
    }

    // ---- remove, eject --------------------------------------------------------------------------

    /// <summary>Delete…: the core's question, then the folder goes to the Recycle Bin and a toast says so. A running machine is refused by the core.</summary>
    public async Task RemoveAsync(string key, bool confirmed = false)
    {
        var name = NameOf(key);
        try
        {
            if (!confirmed)
            {
                if (!CommandOn("machine.remove", _core.Status(key).State, key)) { Say(name + " is running. Power off to remove it.", severity: InfoBarSeverity.Warning); return; }
                var left = await _core.RemovePlanAsync(key);
                if ((await AskAsync(new OrigamiAlertKind.Remove(name, left.ToArray())))?.Role != ButtonRole.Destructive) return;
            }
            await _core.RemoveAsync(key);
        }
        catch (Exception e) { Say(e.Message, severity: InfoBarSeverity.Error); return; }
        Say(OrigamiFfiMethods.OrigamiToast(new OrigamiToastKind.Removed(name), OrigamiPlatform.Windows).Text);
        LibraryWindow.Reload();
    }

    async Task EjectAsync(string key)
    {
        var cd = (await _core.SettingsAsync(key)).Drives.FirstOrDefault(d => d.Kind == "cdrom");
        if (cd is null) return;
        await _core.ChangeMediaAsync(key, cd.Name, null);
        Say(OrigamiFfiMethods.OrigamiToast(new OrigamiToastKind.DiscEjected(), OrigamiPlatform.Windows).Text);
    }

    // ---- toasts ---------------------------------------------------------------------------------

    string _lastSaid = "";

    /// <summary>A toast for a few seconds, in the status bar's row: the picture is a native window that XAML cannot draw over, and a row of its own would resize it.</summary>
    void Say(string text, string? action = null, Action? onAction = null, InfoBarSeverity severity = InfoBarSeverity.Informational)
    {
        _lastSaid = text;
        ToastText.Text = text;
        if (severity == InfoBarSeverity.Informational) ToastText.ClearValue(TextBlock.ForegroundProperty);
        else ToastText.Foreground = Ui.ToneBrush(severity == InfoBarSeverity.Error ? Tone.Critical : Tone.Caution);
        ToastActions.Children.Clear();
        if (action is not null && onAction is not null)
        {
            var b = new Button { Content = action, MinHeight = 0, Height = 22, Padding = new Thickness(8, 0, 8, 0), FontSize = 12 };
            AutomationProperties.SetAutomationId(b, "toast.action");
            b.Click += (_, _) => onAction();
            ToastActions.Children.Add(b);
        }
        Toast.Visibility = Visibility.Visible;
        _toastUntil = Environment.TickCount64 + (long)Tokens.Motion.ToastMs;
        _toastTimer.Stop();
        _toastTimer.Interval = TimeSpan.FromMilliseconds(Tokens.Motion.ToastMs);
        _toastTimer.Start();
    }

    long _toastUntil;
    /// <summary>How many times the toast timer itself has fired.</summary>
    public int ToastTicks { get; private set; }

    /// <summary>Clears the toast and its row. The timer calls it, and so does every refresh once the time is up, so a toast whose timer
    /// never fired cannot stay on the status bar's row.</summary>
    void HideToast()
    {
        _toastTimer.Stop();
        Toast.Visibility = Visibility.Collapsed;
        ToastText.Text = "";
        ToastActions.Children.Clear();
    }

    /// <summary>Self-test: say something as the app does, and read back what the toast shows.</summary>
    public void SayForTest(string text) => Say(text);
    public string ToastTextForTest => Toast.Visibility == Visibility.Visible ? ToastText.Text : "";
    public string ToastStateForTest => $"{Toast.Visibility} '{ToastText.Text}' timer running {_toastTimer.IsRunning} for {_toastUntil - Environment.TickCount64} ms";

    /// <summary>Whether the toast offers an action such as Show in Explorer, for the self-test.</summary>
    public string? ToastActionForTest => ToastOpenForTest && ToastActions.Children.FirstOrDefault() is Button b ? b.Content as string : null;
    public bool ToastOpenForTest => Toast.Visibility == Visibility.Visible;

    // ---- Install IRIX ------------------------------------------------------------------------

    static readonly Dictionary<string, InstallWindow> _installs = new();
    public InstallWindow? InstallForTest(string key) => _installs.GetValueOrDefault(key);

    /// <summary>One assistant per machine: asking again brings the open one forward.</summary>
    void OpenInstall(string key)
    {
        if (!IsLibrary) { LibraryWindow.OpenInstall(key); return; } // the assistant and its guide belong to the library window
        if (!_installs.TryGetValue(key, out var w))
        {
            var name = _core.Machines().First(m => m.Key == key).Name;
            w = new InstallWindow(this, (UniffiCoreClient)_core, key, name, () => { ShowMachine(key); Activate(); }, TellAsync);
            w.Closed += (_, _) => { _installs.Remove(key); _core.SetInstalling(key, false); RefreshGuide(); ReportUse(key); };
            w.GuideChanged += () => { _core.SetInstalling(key, w.GuideSteps is not null && !w.Closing); RefreshGuide(); ReportUse(key); };
            _installs[key] = w;
        }
        if (w.GuideSteps is null) w.Activate(); else ShowGuide(true);
    }

    /// <summary>Whether an install is under way on this assistant's machine; the one place quit and window close ask.</summary>
    static bool InstallRunning(InstallWindow w) => w.Serving;

    /// <summary>The core's prompt for quitting or closing a window during an install; true to stop it and the machine.</summary>
    async Task<bool> ConfirmStopInstallsAsync(bool window = false)
    {
        var t = uniffi.origami_ffi.OrigamiFfiMethods.OrigamiInstallTexts();
        var ask = new ContentDialog
        {
            XamlRoot = Root.XamlRoot, Title = t.QuitHeading, Content = window ? t.WindowText : t.QuitText,
            PrimaryButtonText = window ? t.StopAndClose : t.StopAndQuit, CloseButtonText = t.Keep, DefaultButton = ContentDialogButton.Close,
        };
        if (Ui.Destructive is { } bad) ask.PrimaryButtonStyle = bad;
        return await ShowDialogAsync(ask) == ContentDialogResult.Primary;
    }

    /// <summary>A note after the assistant has closed; it waits for any other dialog on this window.</summary>
    async Task TellAsync(string text) =>
        await ShowDialogAsync(new ContentDialog { XamlRoot = Root.XamlRoot, Title = Ui.T(OrigamiUiString.InstallIrix), Content = text, CloseButtonText = Ui.T(OrigamiUiString.Done) });

    /// <summary>Nothing selected, as at a first launch with nothing to restore.</summary>
    public void ClearSelectionForTest() { foreach (var id in Ws.Reset()) CloseMachineWindow(id); Refresh(); }
    public void SelectForTest(string key) => Select(key);
    static DiagnosticsWindow? _diag;
    public DiagnosticsWindow? DiagnosticsForTest() => _diag;

    /// <summary>The app's one Diagnostics window; it shows whichever machine this window has selected.</summary>
    void OpenDiagnostics()
    {
        if (_diag is null)
        {
            var w = _diag = new DiagnosticsWindow(_core, () => SelectedKey, key => (Display.Wakes, Display.Presents));
            w.Closed += (_, _) => { if (_diag == w) _diag = null; };
        }
        _diag.Activate();
    }
    public ConsoleView? ConsoleForTest(string key) => _consoles.GetValueOrDefault(key)?.View;
    /// <summary>Machines whose current run has had its first fit; a key leaves when its run ends.</summary>
    readonly HashSet<string> _sized = new();
    public const double MinWidthDips = 900, MinHeightDips = 600;

    PixelRect WindowRect => new(AppWindow.Position.X, AppWindow.Position.Y, AppWindow.Size.Width, AppWindow.Size.Height);
    public PixelRect WorkArea
    {
        get
        {
            var w = Microsoft.UI.Windowing.DisplayArea.GetFromWindowId(AppWindow.Id, Microsoft.UI.Windowing.DisplayAreaFallback.Nearest).WorkArea;
            return new(w.X, w.Y, w.Width, w.Height);
        }
    }

    void MoveResize(PixelRect r) => AppWindow.MoveAndResize(new Windows.Graphics.RectInt32(r.X, r.Y, r.W, r.H));

    /// <summary>The opening size, in DIPs, kept inside the work area.</summary>
    public void SizeToDips(double w, double h)
    {
        var s = Win32.GetDpiForWindow(Hwnd) / 96.0;
        MoveResize(ViewScale.Within(WindowRect, WorkArea, (int)Math.Round(w * s), (int)Math.Round(h * s)));
    }

    /// <summary>Once per machine run, when its first picture arrives: grow the window to show the picture at 1 DIP per guest pixel, or the
    /// largest that fits the work area. A maximised, minimised or full-screen window is left alone.</summary>
    void SizeForPicture(string key)
    {
        if (Display.HeadWidth <= 0 || !_sized.Add(key)) return;
        if (AppWindow.Presenter is not Microsoft.UI.Windowing.OverlappedPresenter { State: Microsoft.UI.Windowing.OverlappedPresenterState.Restored }) return;
        var (pw, ph) = Display.PaneSize;
        var s = Root.XamlRoot.RasterizationScale;
        var d = ViewScale.FirstScale(WindowRect, WorkArea, s, pw, ph, Display.HeadWidth, Display.HeadHeight);
        var want = ViewScale.WindowFor(WindowRect, WorkArea, s, pw, ph, Display.HeadWidth, Display.HeadHeight, MinWidthDips, MinHeightDips, d);
        if (ViewScale.Grown(WindowRect, WorkArea, want) is { } r) MoveResize(r);
    }

    /// <summary>View menu: resize the window once so the picture is <paramref name="dipsPerGuest"/> DIPs per guest pixel; free resizing fills after.</summary>
    void SizeWindowForPicture(double dipsPerGuest, string name)
    {
        Say(OrigamiFfiMethods.OrigamiToast(new OrigamiToastKind.PictureSize(name), OrigamiPlatform.Windows).Text);
        if (Display.HeadWidth <= 0 || AppWindow.Presenter is not Microsoft.UI.Windowing.OverlappedPresenter { State: Microsoft.UI.Windowing.OverlappedPresenterState.Restored }) return;
        var (pw, ph) = Display.PaneSize;
        MoveResize(ViewScale.WindowFor(WindowRect, WorkArea, Root.XamlRoot.RasterizationScale, pw, ph, Display.HeadWidth, Display.HeadHeight, MinWidthDips, MinHeightDips, dipsPerGuest));
    }

    /// <summary>Self-test: the window lies in its monitor's work area.</summary>
    public bool InsideWorkArea
    {
        get { var (r, wa) = (WindowRect, WorkArea); return r.X >= wa.X - 2 && r.Y >= wa.Y - 2 && r.X + r.W <= wa.X + wa.W + 2 && r.Y + r.H <= wa.Y + wa.H + 2; }
    }

    AboutWindow? _about;
    public AboutWindow? AboutForTest => _about;

    void OpenAbout()
    {
        if (_about != null) { _about.Activate(); return; }
        // The cube shows a running machine's screen only while AboutWindow.ReflectsRunningMachine is on.
        var key = SelectedKey;
        var live = key != null && _core.Status(key).State is MachineState.Running && Display.Attached ? key : null;
        _about = new AboutWindow(_core, live, Dark);
        _about.Closed += (_, _) => _about = null;
        _about.Activate();
    }

    string? _lastShot;
    public string? LastScreenshot => _lastShot;
    public bool ShowInExplorerVisible => ToastActionForTest is not null;

    async Task ScreenshotAsync(string key)
    {
        try
        {
            var name = _core.Machines().FirstOrDefault(x => x.Key == key)?.Name ?? "Origami";
            _lastShot = await Screenshots.SaveAsync(_core, key, name);
            var toast = OrigamiFfiMethods.OrigamiToast(new OrigamiToastKind.ScreenshotSaved(), OrigamiPlatform.Windows);
            Say(toast.Text, toast.Action, ShowInExplorer);
        }
        catch (Exception e) { Say("Screenshot failed: " + e.Message, severity: InfoBarSeverity.Error); }
    }

    void ShowInExplorer()
    {
        if (_lastShot is { } p && File.Exists(p))
            System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo("explorer.exe", $"/select,\"{p}\"") { UseShellExecute = true });
    }

    // ---- the install guide in the pane -----------------------------------------------------------

    bool _guideShown, _guideWanted = true;
    string _guideSig = "";
    readonly HashSet<string> _guideDone = new();
    InstallWindow? GuideOwner => IsLibrary && SelectedKey is { } k && _installs.GetValueOrDefault(k) is { GuideSteps: not null, Closing: false } w ? w : null;
    public bool GuideShownForTest => _guideShown;
    public string GuideHeaderForTest => GuideHost.Children.OfType<TextBlock>().FirstOrDefault()?.Text ?? "";
    public int GuideStepsForTest => GuideHost.Children.OfType<FrameworkElement>().Count(e => e.Tag is int);
    public IReadOnlyList<string> GuideTypedForTest => GuideHost.Children.OfType<FrameworkElement>().SelectMany(Descend).OfType<TextBlock>()
        .Where(t => t.FontFamily.Source.StartsWith("Cascadia")).Select(t => t.Text).ToList();
    static IEnumerable<DependencyObject> Descend(DependencyObject o)
    {
        yield return o;
        for (var i = 0; i < VisualTreeHelper.GetChildrenCount(o); i++)
            foreach (var c in Descend(VisualTreeHelper.GetChild(o, i))) yield return c;
    }
    public string GuideFooterForTest => GuideHost.Children.Concat(GuideFooter.Children).OfType<FrameworkElement>().SelectMany(Descend).OfType<TextBlock>().FirstOrDefault(t => AutomationProperties.GetAutomationId(t) == "install.footer.server")?.Text ?? "";
    public string GuideFailureForTest => GuideHost.Children.Concat(GuideFooter.Children).OfType<FrameworkElement>().SelectMany(Descend).OfType<TextBlock>().FirstOrDefault(t => t.Foreground is SolidColorBrush b && b == Ui.ToneBrush(Tone.Critical))?.Text ?? "";
    public Button? GuideButtonForTest(string id) => GuideHost.Children.Concat(GuideFooter.Children).OfType<FrameworkElement>().SelectMany(Descend).OfType<Button>().FirstOrDefault(b => AutomationProperties.GetAutomationId(b) == id);

    /// <summary>The library or the guide in the pane. The guide is on offer while the selected machine's install runs.</summary>
    public void ShowGuide(bool on)
    {
        _guideWanted = on;
        if (on && !_paneOpen) SetPane(true);
        RefreshGuide();
    }

    /// <summary>Puts the pane in step with the install: the guide where there is one to show, else the library.</summary>
    void RefreshGuide()
    {
        var w = GuideOwner;
        var show = w is not null && _guideWanted;
        if (_guideShown != show) { _guideShown = show; _guideSig = ""; }
        Library.Visibility = show ? Visibility.Collapsed : Visibility.Visible;
        GuideScroll.Visibility = show ? Visibility.Visible : Visibility.Collapsed;
        GuideBack.Visibility = show ? Visibility.Visible : Visibility.Collapsed;
        GuideShow.Visibility = w is not null && !show ? Visibility.Visible : Visibility.Collapsed;
        LibraryHeading.Text = show ? Ui.T(OrigamiUiString.InstallIrix) : Ui.T(OrigamiUiString.Machines);
        NewMachineButton.Visibility = show ? Visibility.Collapsed : Visibility.Visible;
        GuideFooter.Visibility = show ? Visibility.Visible : Visibility.Collapsed;
        if (!show || w is null) return;
        var steps = w.GuideSteps!;
        var seen = w.GuideSeen();
        var done = w.Serial ? seen : steps.Select((s, i) => (s, i)).TakeWhile(t => _guideDone.Contains(t.i.ToString())).Count();
        var sig = $"{steps.Length}|{done}|{w.Serial}|{w.Automatic}|{w.GuideFooter}|{w.CanInstall}|{w.CanFixed}|{w.Applying}|{w.ApplyLine}|{w.ApplyFailure}|{w.ErrorText}|{w.CanFinish}|{w.MachineStopped}|{_core.Status(SelectedKey!).State}";
        if (sig == _guideSig) return;
        _guideSig = sig;
        BuildGuide(w, steps, done);
    }

    void BuildGuide(InstallWindow w, OrigamiGuideStep[] steps, int done)
    {
        var running = _core.Status(SelectedKey!).State == MachineState.Running;
        var mono = new FontFamily("Cascadia Mono, Consolas");
        var caption = (Style)Application.Current.Resources["CaptionTextBlockStyle"];
        GuideHost.Children.Clear();
        GuideHost.Children.Add(new TextBlock { Text = OrigamiFfiMethods.OrigamiGuideHeader((uint)Math.Min(done + 1, steps.Length), (uint)steps.Length), Style = (Style)Application.Current.Resources["BodyStrongTextBlockStyle"] });
        if (w.Automatic)
        {
            // Origami types the package commands; the steps still show where the install is.
            GuideHost.Children.Add(new TextBlock { Text = w.ApplyHint, TextWrapping = TextWrapping.Wrap, Foreground = Ui.Secondary, Style = caption });
        }
        for (var i = 0; i < steps.Length; i++)
        {
            var step = steps[i];
            var id = i;
            if (i < done)
            {
                // Done steps fold to one line.
                GuideHost.Children.Add(new StackPanel
                {
                    Tag = id, Orientation = Orientation.Horizontal, Spacing = 8,
                    Children =
                    {
                        new FontIcon { Glyph = "\uE73E", FontSize = 12, Foreground = Ui.ToneBrush(Tone.Success) },
                        new TextBlock { Text = step.Title, Foreground = Ui.Secondary, TextTrimming = TextTrimming.CharacterEllipsis },
                        new TextBlock { Text = Ui.T(w.Serial ? OrigamiUiString.Seen : OrigamiUiString.Done), Foreground = Ui.Secondary, Style = caption, VerticalAlignment = VerticalAlignment.Center },
                    },
                });
                continue;
            }
            if (i > done)
            {
                GuideHost.Children.Add(new TextBlock { Tag = id, Text = step.Title, Foreground = Ui.Secondary, TextTrimming = TextTrimming.CharacterEllipsis, Margin = new Thickness(20, 0, 0, 0) });
                continue;
            }
            var open = new StackPanel { Spacing = 6 };
            open.Children.Add(new TextBlock { Text = step.Title, Style = (Style)Application.Current.Resources["BodyStrongTextBlockStyle"], TextWrapping = TextWrapping.Wrap });
            if (step.Watch is { Length: > 0 } watch)
            {
                open.Children.Add(new TextBlock { Text = Ui.T(OrigamiUiString.WatchFor), Foreground = Ui.Secondary, Style = caption });
                open.Children.Add(new TextBlock { Text = watch, FontFamily = mono, TextWrapping = TextWrapping.Wrap, IsTextSelectionEnabled = true });
                if (w.Serial) open.Children.Add(new TextBlock { Text = OrigamiFfiMethods.OrigamiWaitingFor(watch), Foreground = Ui.Secondary, Style = caption });
            }
            if (step.Typed.Length > 0)
            {
                open.Children.Add(new TextBlock { Text = Ui.T(OrigamiUiString.TypeLabel), Foreground = Ui.Secondary, Style = caption });
                foreach (var t in step.Typed)
                {
                    var line = (t.Prompt is { Length: > 0 } pr ? pr + " " : "") + t.Text;
                    open.Children.Add(new TextBlock { Text = line, FontFamily = mono, TextWrapping = TextWrapping.Wrap, IsTextSelectionEnabled = true });
                }
                var tools = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
                var typed = string.Join("\n", step.Typed.Select(t => t.Text == "Return" ? "" : t.Text));
                var copy = new Button { Content = Ui.T(OrigamiUiString.Copy) };
                AutomationProperties.SetAutomationId(copy, $"guide.copy.{i}");
                copy.Click += (_, _) => CopyToClipboard(typed);
                tools.Children.Add(copy);
                if (w.Serial && step.Send is { } send && running)
                {
                    var type = new Button { Content = Ui.T(OrigamiUiString.TypeIt) };
                    AutomationProperties.SetAutomationId(type, $"guide.typeit.{i}");
                    type.Click += (_, _) => w.TypeText(send);
                    tools.Children.Add(type);
                }
                open.Children.Add(tools);
            }
            if (step.Note is { } note)
                open.Children.Add(new TextBlock { Text = note.Text, TextWrapping = TextWrapping.Wrap, Style = caption, Foreground = note.Warning ? Ui.ToneBrush(Tone.Critical) : Ui.Secondary });
            if (!w.Serial)
            {
                var ok = new Button { Content = Ui.T(OrigamiUiString.Done), Style = (Style)Application.Current.Resources["AccentButtonStyle"] };
                AutomationProperties.SetAutomationId(ok, $"guide.done.{i}");
                ok.Click += (_, _) => { _guideDone.Add(id.ToString()); _guideSig = ""; RefreshGuide(); };
                open.Children.Add(ok);
            }
            GuideHost.Children.Add(new Border
            {
                Tag = id, Child = open, Padding = new Thickness(12), CornerRadius = new CornerRadius(Tokens.Radius.Control),
                Background = Ui.CardFill, BorderBrush = Ui.CardStroke, BorderThickness = new Thickness(1),
            });
        }
        var footer = new StackPanel();
        if (w.GuideFooter is { Length: > 0 } f)
        {
            var line = new TextBlock { Text = f, TextWrapping = TextWrapping.Wrap, Foreground = Ui.Secondary, Style = caption };
            AutomationProperties.SetAutomationId(line, "install.footer.server");
            footer.Children.Add(line);
        }
        if (w.ErrorText.Length > 0) footer.Children.Add(new TextBlock { Text = w.ErrorText, TextWrapping = TextWrapping.Wrap, Foreground = Ui.ToneBrush(Tone.Critical) });
        if (w.ApplyFailure.Length > 0) footer.Children.Add(new TextBlock { Text = w.ApplyFailure, TextWrapping = TextWrapping.Wrap, Foreground = Ui.ToneBrush(Tone.Critical) });
        if (w.Applying && w.ApplyLine.Length > 0) footer.Children.Add(new TextBlock { Text = w.ApplyLine, TextWrapping = TextWrapping.Wrap, Foreground = Ui.Secondary, Style = caption });
        if (w.MachineStopped)
        {
            footer.Children.Add(new TextBlock { Text = Ui.T(OrigamiUiString.TheMachineStopped), TextWrapping = TextWrapping.Wrap });
            var again = new Button { Content = Ui.T(OrigamiUiString.StartAgain) };
            AutomationProperties.SetAutomationId(again, "guide.startagain");
            again.Click += (_, _) => w.StartAgain();
            footer.Children.Add(again);
        }
        var buttons = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        if (w.CanInstall) buttons.Children.Add(Guide("guide.install", Ui.T(OrigamiUiString.Install), w.RunInstall, accent: true));
        if (w.Applying) buttons.Children.Add(Guide("guide.stop", Ui.T(OrigamiUiString.CancelInstall), w.StopInstall));
        if (w.CanFixed) buttons.Children.Add(Guide("guide.fixed", Ui.T(OrigamiUiString.IFixedItAtInst), w.InstallFixed));
        if (w.CanFinish) buttons.Children.Add(Guide("guide.finish", w.ContinueLabel, w.FinishInstall, accent: true));
        if (!w.Applying) buttons.Children.Add(Guide("guide.cancel", Ui.T(OrigamiUiString.CancelInstall), () => _ = w.CancelAsync()));
        footer.Children.Add(buttons);
        GuideFooter.Children.Clear();
        foreach (var c in footer.Children.ToList()) { footer.Children.Remove(c); GuideFooter.Children.Add(c); }
    }

    static Button Guide(string id, string label, Action click, bool accent = false)
    {
        var b = new Button { Content = label };
        if (accent) b.Style = (Style)Application.Current.Resources["AccentButtonStyle"];
        AutomationProperties.SetAutomationId(b, id);
        b.Click += (_, _) => click();
        return b;
    }

    static void CopyToClipboard(string text)
    {
        var pkg = new Windows.ApplicationModel.DataTransfer.DataPackage();
        pkg.SetText(text);
        Windows.ApplicationModel.DataTransfer.Clipboard.SetContent(pkg);
    }

    // ---- emulated CPU load -------------------------------------------------------------------

    DispatcherQueueTimer? _cpuTimer;
    int _cpuBusy;
    OsviewScene? _scene;
    public bool CpuPanelShown => CpuPanelBox.Visibility == Visibility.Visible;
    public long CpuPolls { get; private set; }
    /// <summary>Each bar in words, one per line, or the note when there are none.</summary>
    public string CpuText => string.Join("\n", CpuBars.Children.Select(c => Microsoft.UI.Xaml.Automation.AutomationProperties.GetName(c)));
    public string CpuTitleText => CpuTitle.Text;

    public void SetCpuPanel(bool on)
    {
        CpuButton.IsChecked = on;
        CpuPanelBox.Visibility = on ? Visibility.Visible : Visibility.Collapsed;
        if (!on) { _cpuTimer?.Stop(); return; } // hidden means no polling
        _cpuTimer ??= _ui.CreateTimer();
        _cpuTimer.Interval = CpuPanel.Interval;
        _cpuTimer.Tick -= CpuTick; _cpuTimer.Tick += CpuTick;
        _cpuTimer.Start();
        CpuTick(null, null);
    }

    async void CpuTick(object? s, object? e)
    {
        if (Interlocked.Exchange(ref _cpuBusy, 1) == 1) return;
        try
        {
            var key = SelectedKey;
            ShowCpu(key is null ? CpuPanel.Message(Ui.T(OrigamiUiString.SelectAMachineFirst), _scene?.Caption ?? "") : await _core.OsviewAsync(key));
            CpuPolls++;
        }
        catch (Exception ex) { ShowCpu(CpuPanel.Message(ex.Message, _scene?.Caption ?? "")); }
        finally { _cpuBusy = 0; }
    }

    static SolidColorBrush Brush(uint rgb) => new(Color.FromArgb(255, (byte)(rgb >> 16), (byte)(rgb >> 8), (byte)rgb));

    // gr_osview style: a bold italic title and coloured legend over a black-framed bar of segments, with a heavy ruler marked in tenths.
    void ShowCpu(OsviewScene v)
    {
        _scene = v;
        CpuPanelBox.Background = Brush(v.Background);
        CpuTitle.Text = v.Caption;
        CpuBars.Children.Clear();
        if (v.Bars.Count == 0)
        {
            var note = new TextBlock { Text = CpuPanel.Empty(v), FontSize = 12, Foreground = Brush(0x000000) };
            Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(note, note.Text);
            CpuBars.Children.Add(note);
            return;
        }
        foreach (var b in v.Bars)
        {
            var head = new TextBlock { FontSize = 12, FontWeight = Microsoft.UI.Text.FontWeights.Bold, FontStyle = Windows.UI.Text.FontStyle.Italic };
            head.Inlines.Add(new Microsoft.UI.Xaml.Documents.Run { Text = b.Title + ":", Foreground = Brush(0x000000) });
            foreach (var k in b.Legend)
                head.Inlines.Add(new Microsoft.UI.Xaml.Documents.Run { Text = " " + k.Label, Foreground = Brush(k.Rgb) });
            var segs = new Grid { Height = 20 };
            var ticks = new Grid { Height = 20 };
            for (var i = 0; i < b.Segments.Count; i++)
            {
                segs.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(Math.Max(b.Segments[i].Fraction, 0), GridUnitType.Star) });
                var r = new Microsoft.UI.Xaml.Shapes.Rectangle { Fill = Brush(b.Segments[i].Rgb) };
                Grid.SetColumn(r, i);
                segs.Children.Add(r);
            }
            for (var t = 0; t < v.Ticks; t++)
            {
                ticks.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
                if (t == v.Ticks - 1) break;
                var mark = new Microsoft.UI.Xaml.Shapes.Rectangle { Width = 1, Height = 10, HorizontalAlignment = HorizontalAlignment.Right, VerticalAlignment = VerticalAlignment.Bottom, Fill = Brush(0x000000) };
                Grid.SetColumn(mark, t);
                ticks.Children.Add(mark);
            }
            var face = new Grid();
            face.Children.Add(segs);
            face.Children.Add(ticks);
            var frame = new Border { Background = Brush(v.BarBackground), BorderBrush = Brush(v.BarBackground), BorderThickness = new Thickness(2, 2, 2, 5), Child = face };
            var item = new StackPanel { Spacing = 2 };
            item.Children.Add(head);
            item.Children.Add(frame);
            Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(item, CpuPanel.Summary(b));
            CpuBars.Children.Add(item);
        }
    }

    void OpenConsole(string key)
    {
        if (!_consoles.TryGetValue(key, out var w))
        {
            w = new ConsoleWindow(_core, key, TermFor(key));
            _engaged.Add(key);
            w.View.UseChanged += () => ReportUse(key);
            w.View.Engaged += () => Engage(key);
            w.Closed += (_, _) =>
            {
                _consoles.Remove(key);
                if (!Up().Any(m => m.Key == key)) DropConsole(key);
                ReportUse(key);
            };
            _consoles[key] = w;
        }
        w.Activate();
    }

    // ---- view -------------------------------------------------------------------------------

    bool _wasCaptured;

    void RefreshPointerUi()
    {
        PointerButton.IsChecked = Display.Mode == PointerMode.Capture;
        // Said as a toast below the picture, which a native window keeps XAML from drawing over.
        if (Display.Captured && !_wasCaptured) Say(OrigamiFfiMethods.OrigamiCaptureHint(OrigamiPlatform.Windows));
        _wasCaptured = Display.Captured;
        RefreshStatusBar();
    }

    /// <summary>The bar under the picture: its size and the pointer, from the core, and only while the machine runs.</summary>
    void RefreshStatusBar()
    {
        var key = SelectedKey;
        var bar = key is null || _prefsOpen ? null : _core.StatusBar(key, Display.Mode != PointerMode.Capture, Display.Captured);
        PictureSize.Text = bar?.Picture ?? "";
        PointerStatus.Text = bar?.Pointer ?? "";
        // Its row is there from the moment the picture shows, so the pane the window is sized from
        // does not lose 24 pixels when the core's first line arrives.
        // The library window keeps the row whatever it shows, so switching machines never resizes the picture.
        StatusBar.Visibility = IsLibrary || bar is { Picture: not null } or { Pointer: not null } || Display.Visibility == Visibility.Visible ? Visibility.Visible : Visibility.Collapsed;
    }

    public bool StatusBarShownForTest => StatusBar.Visibility == Visibility.Visible;
    public string StatusBarTextForTest => PictureSize.Text + "|" + PointerStatus.Text;

    bool _previewStart;
    Tone? _headerTone;

    void Refresh()
    {
        if (_closed) return;
        if (Toast.Visibility == Visibility.Visible && Environment.TickCount64 >= _toastUntil) HideToast();
        if (_previewStart) return; // the self-test is showing the starting pane by hand
        if (IsLibrary) { SyncLibrary(); RefreshRows(); RefreshGuide(); NoteStops(); }
        foreach (var m in _core.Machines())
            if (m.State is MachineState.Stopped or MachineState.Exited) _sized.Remove(m.Key);
        var up = Up().Select(m => m.Key).ToHashSet();
        foreach (var k in _terminals.Keys.Union(_views.Keys).Where(x => !up.Contains(x)).ToList()) DropConsole(k); // a console lives as long as its machine runs

        // A row left over from a library that was just replaced is not a machine to show.
        var key = SelectedKey is { } picked && _core.Machines().Any(m => m.Key == picked) ? picked : null;
        // The library window's selection may be in a window of its own: its page says so, and this window draws nothing of it.
        var elsewhere = IsLibrary && key is not null ? Ws.WindowOf(key) : null;
        OwnWindowPanel.Visibility = Visibility.Collapsed;
        EmptyPanel.Visibility = Visibility.Collapsed;
        // The cube holds a child window and a GPU surface, so it lives only while the starting pane shows.
        var starting = key != null && elsewhere is null && !_prefsOpen && _core.Status(key).State == MachineState.Starting;
        if (!starting) StartCube.Close();
        if (key is not null || _prefsOpen) EmptyCube.Close();
        HeroScroll.Visibility = StartingPanel.Visibility = Display.Visibility = Tint.Visibility = Visibility.Collapsed;
        Settings.Visibility = _prefsOpen ? Visibility.Visible : Visibility.Collapsed;
        PageHeader.Visibility = key is not null && !_prefsOpen ? Visibility.Visible : Visibility.Collapsed;
        if (key is null)
        {
            var empty = OrigamiFfiMethods.OrigamiEmptyState(_core.Machines().Count > 0 ? OrigamiEmptyKind.NoneSelected : OrigamiEmptyKind.NoMachines);
            EmptyPanel.Visibility = _prefsOpen ? Visibility.Collapsed : Visibility.Visible;
            EmptyTitle.Text = empty.Title;
            EmptyHint.Text = empty.Sentence;
            EmptyButton.Visibility = empty.Button is null ? Visibility.Collapsed : Visibility.Visible;
            if (empty.Button is { } label) EmptyButton.Content = label;
            RefreshStatusBar();
            if (!_prefsOpen) ShowEmptyCube();
            PlaceConsoles(null, null);
            return;
        }

        var info = _core.Machines().First(m => m.Key == key);
        var st = _core.Status(key);
        var row = _core.Row(key);
        var shown = row.State;
        HeaderName.Text = info.Name;
        AutomationProperties.SetName(HeaderName, info.Name);
        HeaderState.Text = row.Word;
        // A machine window is named for its machine, as the library window is for the app.
        if (!IsLibrary) { Title = AppTitleBar.Title = info.Name; AppTitleBar.Subtitle = row.Word; }
        if (_headerTone != row.Tone || HeaderDot.Content is null != (row.Tone == Tone.None))
        {
            _headerTone = row.Tone;
            HeaderDot.Content = row.Tone == Tone.None ? null : Ui.Dot(row.Tone);
        }
        UpdateCommands(st.State, key, info);
        BuildCards(info);
        StageText.Text = st.Note ?? "";
        NoteDiskFull(key, st);

        if (_prefsOpen) { Display.Hide(); PlaceConsoles(null, null); RefreshStatusBar(); return; }
        if (elsewhere is not null)
        {
            Detach();
            var page = OrigamiFfiMethods.OrigamiInOwnWindow(info.Name);
            OwnWindowTitle.Text = page.Title;
            OwnWindowPanel.Visibility = Visibility.Visible;
            PlaceConsoles(null, null);
            RefreshStatusBar();
            return;
        }
        var stage = st.State is MachineState.Running or MachineState.Paused ? _core.Stage(key) : null;
        var panelOn = stage is { HasScreen: true } && _settings.PanelFor(key);
        string? consoleStage = null;
        if (stage is null) _surface.Remove(key); else NoteStage(key, stage);
        if (shown is ShownState.NeedsUpgrade or ShownState.CantOpen)
        {
            Detach();
            ShowTint(ChassisOf(info));
            ShowMachinePage(key, info, st, shown, art: true);
        }
        else
            switch (st.State)
            {
                case MachineState.Stopped:
                case MachineState.Exited:
                case MachineState.LeftRunning: // the page, with its card or Start attaching to the runner that is still up
                    Detach();
                    ShowTint(ChassisOf(info));
                    ShowMachinePage(key, info, st, shown, art: true);
                    break;
                case MachineState.Stopping:
                    Detach();
                    ShowTint(ChassisOf(info));
                    ShowMachinePage(key, info, st, shown, art: false);
                    break;
                case MachineState.Starting:
                    Detach();
                    StartingPanel.Visibility = Visibility.Visible;
                    ShowStartCube(info);
                    break;
                case var _ when stage is { Surface: StageSurface.Console } && !panelOn: // the core says console: no card or cube over it
                    Detach();
                    consoleStage = key;
                    break;
                case var _ when shown == ShownState.NoPicture: // running, nothing drawn yet: the card offers the console
                    Detach();
                    ShowTint(ChassisOf(info));
                    ShowMachinePage(key, info, st, shown, art: false);
                    break;
                default:
                    Display.Visibility = Visibility.Visible;
                    if (_dialogOpen) Display.Hide(); else Display.Show();
                    if (_modeKey != key) { _modeKey = key; Display.Mode = _settings.ModeFor(key); }
                    if (!Display.Attached || _attachedKey != key)
                    {
                        // The panel must be laid out before the child window is placed over it; a console that took the stage since
                        // this was queued must not be pulled from.
                        _ui.TryEnqueue(DispatcherQueuePriority.Low, () => { if (_stageKey != key && SelectedKey == key && !_closed && (!IsLibrary || Ws.WindowOf(key) is null) && Display.Attach(_core, key)) { _attachedKey = key; SizeForPicture(key); if (_dialogOpen) Display.Hide(); } });
                    }
                    break;
            }
        PlaceConsoles(consoleStage, panelOn ? key : null);
        RefreshPointerUi();
    }

    /// <summary>Shows only the commands that fit the machine's state: Start while it is down, the Power off button while it is up.</summary>
    void UpdateCommands(MachineState state, string key, MachineSummary info)
    {
        // A machine that needs an upgrade or cannot be read has nothing to run, console included.
        var unusable = _core.Shown(key) is ShownState.NeedsUpgrade or ShownState.CantOpen;
        bool On(string id) => !unusable && CommandOn(id, state, key);
        string Title(string id) => _commands.First(c => c.Id == id).Title;
        var canStop = On("machine.stop");
        // While it starts the button cancels the start, in the core's words.
        _cancelMode = state == MachineState.Starting;
        var startId = _cancelMode ? "machine.cancel-start" : "machine.start";
        StartButton.Label = Title(startId);
        ToolTipService.SetToolTip(StartButton, Ui.Tooltip(startId));
        StartButton.Visibility = canStop ? Visibility.Collapsed : Visibility.Visible;
        StartButton.IsEnabled = On(startId);
        PowerHost.Visibility = canStop ? Visibility.Visible : Visibility.Collapsed;
        var paused = state == MachineState.Paused;
        _pauseItem.Text = Title(paused ? "machine.resume" : "machine.pause");
        _pauseItem.IsEnabled = On(paused ? "machine.resume" : "machine.pause");
        _muteItem.Text = Ui.T(_core.Status(key).HostAudioMuted ? OrigamiUiString.Unmute : OrigamiUiString.Mute);
        _muteItem.IsEnabled = On("machine.mute");
        foreach (var item in PowerMenu.Items.OfType<MenuFlyoutItem>().Skip(2))
            item.IsEnabled = On(AutomationProperties.GetAutomationId(item) == "cmd.reset" ? "machine.reset" : "machine.force-quit");
        var stage = state is MachineState.Running or MachineState.Paused ? _core.Stage(key) : null;
        var panel = stage is { HasScreen: true } && _settings.PanelFor(key);
        ConsoleButton.IsEnabled = On("view.console") && stage is { HasScreen: true } && !panel;
        ConsoleButton.IsChecked = stage is { Surface: StageSurface.Console };
        ConsoleButton.Label = Ui.T(OrigamiUiString.Console); // the bar keeps the short word; the tooltip says what it will show
        ToolTipService.SetToolTip(ConsoleButton, stage?.Tooltip ?? Ui.Tooltip("view.console"));
        ConsolePanelButton.Label = OrigamiFfiMethods.OrigamiConsolePanelTitle(panel, OrigamiPlatform.Windows);
        ConsolePanelButton.IsEnabled = On("view.console-panel") && stage is { HasScreen: true };
        ConsoleWindowButton.IsEnabled = On("window.console");
        PointerButton.IsEnabled = On("machine.capture-mouse");
        SettingsButton.IsEnabled = On("machine.settings");
        DiagnosticsButton.IsEnabled = On("window.diagnostics");
        ScreenshotButton.IsEnabled = On("machine.screenshot");
        InstallButton.Visibility = info.RunsIrix ? Visibility.Visible : Visibility.Collapsed;
        InstallButton.IsEnabled = On("machine.install-irix");
    }

    /// <summary>The machine's page in place of a picture: its art, the card for its state, Start, and what the machine is.</summary>
    void ShowMachinePage(string key, MachineSummary info, MachineStatus st, ShownState shown, bool art)
    {
        HeroScroll.Visibility = Visibility.Visible;
        HeroImage.Source = art && StillOf(info) is { } hs ? Art(hs.Id, $"hero-{(Dark ? "dark" : "light")}@2x.png") : null;
        HeroImage.Visibility = HeroImage.Source is null ? Visibility.Collapsed : Visibility.Visible;
        var card = _core.Card(key, info.Name, shown);
        // A machine that ended on its own has no card; what the core knows goes behind Show details.
        if (card is null && shown == ShownState.Exited && (st.LastError is { Length: > 0 } || st.Reason.Length > 0))
            card = new CardInfo("", "", Array.Empty<CardAction>(), st.LastError is { Length: > 0 } e ? e : st.Reason);
        FillCard(key, info.Name, card, _upgrading.Contains(key) || shown == ShownState.Saving);
        HeroStart.Visibility = shown is ShownState.Stopped or ShownState.Exited ? Visibility.Visible : Visibility.Collapsed;
        HeroStart.IsEnabled = CommandOn("machine.start", st.State, key);
        Cards.Visibility = shown is ShownState.Stopped or ShownState.Exited or ShownState.LeftRunning ? Visibility.Visible : Visibility.Collapsed;
    }

    /// <summary>The window's background as 0xRRGGBB; the cube's child window has no alpha, so it is filled with this.</summary>
    uint WindowBackground()
    {
        if (Application.Current.Resources.TryGetValue("SolidBackgroundFillColorBase", out var v) && v is Color c)
            return (uint)(c.R << 16 | c.G << 8 | c.B);
        return Dark ? 0x202020u : 0xF3F3F3u;
    }

    /// <summary>The live cube, spinning, on the window's own background, with the machine's chassis colour in the studio horizon.</summary>
    void ShowStartCube(MachineSummary info)
    {
        var reduce = !new Windows.UI.ViewManagement.UISettings().AnimationsEnabled;
        StartCube.WindowHandle = () => Hwnd;
        StartCube.SetStyle(Frame.CubeEnvStudio, 0, StillOf(info)?.Rgb, Dark, true, reduce, WindowBackground());
        StartCube.Show(true);
    }

    Color? _tintFor;

    /// <summary>The chassis colour at the token's top alpha fading to clear at the bottom, over the window colour.</summary>
    void ShowTint(Color chassis)
    {
        if (_tintFor != chassis)
        {
            _tintFor = chassis;
            var brush = new LinearGradientBrush { StartPoint = new Windows.Foundation.Point(0.5, 0), EndPoint = new Windows.Foundation.Point(0.5, 1) };
            brush.GradientStops.Add(new GradientStop { Color = Color.FromArgb(PaneTint.TopAlpha, chassis.R, chassis.G, chassis.B), Offset = 0 });
            brush.GradientStops.Add(new GradientStop { Color = Color.FromArgb(PaneTint.BottomAlpha, chassis.R, chassis.G, chassis.B), Offset = 1 });
            Tint.Background = brush;
        }
        Tint.Visibility = Visibility.Visible;
    }

    public Color? TintForTest => Tint.Visibility == Visibility.Visible ? _tintFor : null;
    public double TintTopAlphaForTest => (Tint.Background as LinearGradientBrush)?.GradientStops[0].Color.A ?? -1;
    public double TintBottomAlphaForTest => (Tint.Background as LinearGradientBrush)?.GradientStops[1].Color.A ?? -1;

    /// <summary>The live cube, slowly turning, on the window's own background, while no machine is chosen.</summary>
    void ShowEmptyCube()
    {
        var reduce = !new Windows.UI.ViewManagement.UISettings().AnimationsEnabled;
        EmptyCube.WindowHandle = () => Hwnd;
        EmptyCube.SetStyle(Frame.CubeEnvStudio, 0, null, Dark, true, reduce, WindowBackground());
        EmptyCube.Show(true);
    }

    public CubeHost EmptyCubeForTest => EmptyCube;
    public string EmptyTitleForTest => EmptyTitle.Text;

    /// <summary>Self-test hook: the starting pane as it looks while a machine starts.</summary>
    public void PreviewStarting()
    {
        _previewStart = true;
        _prefsOpen = false;
        Display.Hide(); // the screen's child window is not hidden by collapsing its pane
        HeroScroll.Visibility = Display.Visibility = Visibility.Collapsed;
        StartingPanel.Visibility = Visibility.Visible;
        ShowStartCube(_core.Machines().First(x => x.Key == SelectedKey));
    }
    public CubeHost StartCubeForTest => StartCube;

    /// <summary>Self-test hook: the machine page as it reads in <paramref name="state"/>, with the core's card and state word for it.
    /// No engine is in that state; the words, the card and the layout are the real ones.</summary>
    public void PreviewState(ShownState state)
    {
        var key = SelectedKey!;
        var info = _core.Machines().First(m => m.Key == key);
        _previewStart = true;
        Display.Hide();
        StartingPanel.Visibility = Display.Visibility = Visibility.Collapsed;
        PageHeader.Visibility = Visibility.Visible;
        var label = OrigamiFfiMethods.OrigamiStateLabel(Enum.Parse<OrigamiShownState>(state.ToString()));
        HeaderState.Text = label.Word;
        HeaderDot.Content = label.Tone == OrigamiTone.None ? null : Ui.Dot(Enum.Parse<Tone>(label.Tone.ToString()));
        ShowTint(ChassisOf(info));
        HeroScroll.Visibility = Visibility.Visible;
        HeroImage.Visibility = Visibility.Collapsed;
        HeroStart.Visibility = Cards.Visibility = Visibility.Collapsed;
        _cardSig = "";
        FillCard(key, info.Name, _core.Card(key, info.Name, state), state == ShownState.Saving);
    }

    /// <summary>Self-test hooks for the pictures: the theme, the More menu and a row's menu.</summary>
    public void SetThemeForTest(ElementTheme theme) { Root.RequestedTheme = theme; Root.UpdateLayout(); Ui.Retheme(); }
    /// <summary>The colour of the shared secondary text brush, which must follow the theme.</summary>
    public Windows.UI.Color SecondaryTextForTest => ((SolidColorBrush)Ui.Secondary).Color;
    public Windows.UI.Color CardFillForTest => ((SolidColorBrush)Ui.CardFill).Color;
    public void OpenMoreForTest(bool on) => Toolbar.IsOpen = on;
    public void OpenRowMenuForTest(string key, bool on)
    {
        if (RowFor(key) is not { ContextFlyout: MenuFlyout f } row) return;
        if (on) f.ShowAt(row); else f.Hide();
    }
    public string PowerLabelForTest => PowerLabel.Text;
    /// <summary>Whether a command bar button is switched on.</summary>
    public bool CommandEnabledForTest(string name) => ((Control)((FrameworkElement)Content).FindName(name)).IsEnabled;
    public bool EmptyButtonShownForTest => EmptyPanel.Visibility == Visibility.Visible && EmptyButton.Visibility == Visibility.Visible;
    public void Restore() { _previewStart = false; Refresh(); }

    void Detach() { Display.Detach(); _attachedKey = _modeKey = null; } // also lets go of a captured pointer


    // One terminal and one stage view per running machine: both outlive stage switches and go when the machine stops.
    readonly Dictionary<string, ITerminal> _terminals = new();
    readonly Dictionary<string, ConsoleView> _views = new();
    readonly Dictionary<string, StageSurface> _surface = new(); // what each stage last showed, so a switch is announced once
    // Machines whose console the person chose, clicked or typed in: until then its focus is not use, so a console that came
    // up by itself at a start does not hold the core's switch to the screen.
    readonly HashSet<string> _engaged = new();
    string? _panelKey, _stageKey;
    public void SetEngagedForTest(string key, bool on) { if (on) _engaged.Add(key); else _engaged.Remove(key); ReportUse(key); }
    public ConsoleView? ConsoleStageForTest => _views.Values.FirstOrDefault(v => ReferenceEquals(v.Parent, Stage));
    public ConsoleView? ConsolePanelViewForTest => _views.Values.FirstOrDefault(v => ReferenceEquals(v.Parent, PanelHost));
    public ConsoleView? ConsoleViewForTest(string key) => _views.GetValueOrDefault(key);
    public ITerminal? TerminalForTest(string key) => _terminals.GetValueOrDefault(key);
    public bool ConsoleToggleCheckedForTest => ConsoleButton.IsChecked == true;
    public string ConsoleToggleLabelForTest => (string)ConsoleButton.Label;
    public string ConsoleToggleTipForTest => ToolTipService.GetToolTip(ConsoleButton) as string ?? "";
    public string ConsolePanelLabelForTest => (string)ConsolePanelButton.Label;
    public string AnnouncedForTest { get; set; } = "";
    public bool PanelShownForTest => PanelHost.Visibility == Visibility.Visible;
    public int? PanelTopForTest
    {
        get
        {
            if (PanelHost.Visibility != Visibility.Visible) return null;
            var p = PanelHost.TransformToVisual(null).TransformPoint(new Windows.Foundation.Point(0, 0));
            var pt = new Win32.POINT { X = (int)(p.X * Root.XamlRoot.RasterizationScale), Y = (int)(p.Y * Root.XamlRoot.RasterizationScale) };
            Win32.ClientToScreen(Hwnd, ref pt);
            return pt.Y;
        }
    }

    ITerminal TermFor(string key)
    {
        if (!_terminals.TryGetValue(key, out var term)) _terminals[key] = term = _core.OpenTerminal(key, 24, 80);
        return term;
    }

    ConsoleView? ViewFor(string key)
    {
        if (_views.TryGetValue(key, out var view)) return view;
        try { view = new ConsoleView(_core, key, TermFor(key)); }
        catch (Exception e) { Say("Console: " + e.Message, severity: InfoBarSeverity.Error); return null; }
        view.UseChanged += () => ReportUse(key);
        view.Engaged += () => Engage(key);
        return _views[key] = view;
    }

    void PlaceConsoles(string? stage, string? panel)
    {
        foreach (var k in new[] { stage, panel }) if (k is not null) ViewFor(k);
        foreach (var (k, v) in _views.ToList())
        {
            Panel? host = k == stage ? Stage : k == panel ? PanelHost : null;
            if (ReferenceEquals(v.Parent, host)) continue;
            (v.Parent as Panel)?.Children.Remove(v);
            if (host is null) continue;
            host.Children.Add(v);
            if (host == Stage) FadeIn(v);
            if (host == Stage && !InSidebar()) v.FocusWhenReady(); // arrowing down the list never types into a guest
        }
        _panelKey = panel;
        _stageKey = stage;
        SizerRow.Visibility = PanelHost.Visibility = panel is null ? Visibility.Collapsed : Visibility.Visible;
        if (panel is not null) PanelHost.Height = PanelHeight(_settings.PanelHeightFor(panel));
    }

    double PanelHeight(double want) => Math.Clamp(want, 80, Math.Max(80, PageGrid.ActualHeight - 240));

    void FadeIn(UIElement e)
    {
        var animate = new Windows.UI.ViewManagement.UISettings().AnimationsEnabled;
        e.OpacityTransition = animate ? new ScalarTransition { Duration = TimeSpan.FromMilliseconds(Tokens.Motion.FadeMs) } : null;
        e.Opacity = animate ? 0 : 1;
        if (animate) _ui.TryEnqueue(DispatcherQueuePriority.Low, () => e.Opacity = 1);
    }

    void DropConsole(string key)
    {
        if (_views.Remove(key, out var view)) { (view.Parent as Panel)?.Children.Remove(view); view.Dispose(); ReportUse(key); }
        if (!_consoles.ContainsKey(key) && _terminals.Remove(key, out var term)) term.Dispose();
        _surface.Remove(key);
        _engaged.Remove(key);
    }

    void Engage(string key)
    {
        if (_engaged.Add(key)) ReportUse(key);
    }

    void ReportUse(string key)
    {
        try
        {
            var uses = new[] { _views.GetValueOrDefault(key), _consoles.GetValueOrDefault(key)?.View }.OfType<ConsoleView>().Select(v => v.Use).ToList();
            var guide = _installs.GetValueOrDefault(key) is { GuideSteps: not null, Closing: false };
            _core.SetConsoleUse(key, _engaged.Contains(key) && uses.Any(u => u.Focused), uses.Any(u => u.Selected), uses.Any(u => u.ScrolledBack), guide);
        }
        catch (Exception e) { App.Log("console use: " + e.Message); }
    }

    /// <summary>Tells a screen reader what changed; <paramref name="polite"/> waits for what it is already saying.</summary>
    void Announce(string text, string id, bool polite = false)
    {
        AnnouncedForTest = text;
        Peers.FrameworkElementAutomationPeer.CreatePeerForElement(HeaderName).RaiseNotificationEvent(
            Peers.AutomationNotificationKind.ActionCompleted, polite ? Peers.AutomationNotificationProcessing.MostRecent : Peers.AutomationNotificationProcessing.ImportantMostRecent, text, id);
    }

    readonly HashSet<string> _diskFullTold = new();

    /// <summary>A machine paused for want of disk space says so once, in the core's words, until it runs again.</summary>
    void NoteDiskFull(string key, MachineStatus st)
    {
        if (st.DiskFull is not { Length: > 0 } text) { _diskFullTold.Remove(key); return; }
        if (_diskFullTold.Add(key)) Say(text, severity: InfoBarSeverity.Warning);
    }

    readonly Dictionary<string, ShownState> _lastShown = new();

    /// <summary>A machine nobody is looking at that ends by itself says so in a toast, once, with a way to it. Only a change counts: a stop from an earlier session is on its row, not a toast.</summary>
    void NoteStops()
    {
        foreach (var m in _core.Machines())
        {
            var now = _core.Row(m.Key).State;
            var had = _lastShown.TryGetValue(m.Key, out var before);
            _lastShown[m.Key] = now;
            if (!had || before == ShownState.Exited || now != ShownState.Exited) continue;
            if (Ws.WindowOf(m.Key) is not null || Ws.Selection(0) == m.Key) continue;
            var toast = OrigamiFfiMethods.OrigamiToast(new OrigamiToastKind.StoppedUnexpectedly(m.Name), OrigamiPlatform.Windows);
            Say(toast.Text, toast.Action, () => ShowMachine(m.Key));
        }
    }

    void NoteStage(string key, StageInfo stage)
    {
        if (_surface.TryGetValue(key, out var was) && was != stage.Surface)
        {
            Announce(Ui.T(stage.Surface == StageSurface.Screen ? OrigamiUiString.ShowingTheScreen : OrigamiUiString.ShowingTheConsole), "tab.surface");
        }
        _surface[key] = stage.Surface;
        if (!stage.ScreenReady) return;
        var toast = OrigamiFfiMethods.OrigamiToast(new OrigamiToastKind.ScreenReady(), OrigamiPlatform.Windows);
        Say(toast.Text, toast.Action, () => Choose(key, StageSurface.Screen));
        _core.ScreenReadyShown(key);
    }

    void Choose(string key, StageSurface surface)
    {
        if (surface == StageSurface.Console) _engaged.Add(key);
        _core.ShowSurface(key, surface);
        Refresh();
        // A console takes the keyboard as it is placed; the screen attaches at low priority, so its focus waits behind that.
        if (surface == StageSurface.Screen) _ui.TryEnqueue(DispatcherQueuePriority.Low, () => { if (Display.Attached) Display.FocusDisplay(); });
    }

    void ToggleConsole(string key)
    {
        if (_core.Stage(key) is not { HasScreen: true } stage || _settings.PanelFor(key)) return;
        if (stage.Surface == StageSurface.Screen && _consoles.TryGetValue(key, out var window)) { window.Activate(); return; }
        Choose(key, stage.Surface == StageSurface.Screen ? StageSurface.Console : StageSurface.Screen);
    }

    void SetPanel(string key, bool on)
    {
        _settings.ConsolePanelByMachine[key] = on;
        _store.Save(_settings);
        Refresh();
        if (on) _ui.TryEnqueue(DispatcherQueuePriority.Low, () => _views.GetValueOrDefault(key)?.FocusWhenReady());
    }

    void ResizePanel(double grow)
    {
        if (_panelKey is not { } key) return;
        var h = PanelHeight(PanelHost.ActualHeight + grow);
        PanelHost.Height = h;
        _settings.ConsolePanelHeightByMachine[key] = h;
    }


    // ---- quit -------------------------------------------------------------------------------

    List<MachineSummary> Up() => _core.Machines()
        .Where(m => m.State is MachineState.Running or MachineState.Starting or MachineState.Paused or MachineState.Stopping or MachineState.LeftRunning).ToList();

    /// <summary>The names of the machines that are up now, read from the core (not from what the window last showed).</summary>
    public IReadOnlyList<string> UpNames => Up().Select(m => m.Name).ToList();

    bool _quitting;

    /// <summary>Clean stop, waited for up to a minute; a Stopping or Busy machine is waited on, not failed.</summary>
    async Task<bool> StopClean(MachineSummary m)
    {
        var deadline = DateTime.UtcNow + TimeSpan.FromSeconds(60);
        bool Ended() => _core.Machines().All(x => x.Key != m.Key || x.State is MachineState.Stopped or MachineState.Exited);
        if (_core.Machines().FirstOrDefault(x => x.Key == m.Key)?.State != MachineState.Stopping)
        {
            var clean = _core.PowerOffAsync(m.Key);
            try
            {
                if (await Task.WhenAny(clean, Task.Delay(deadline - DateTime.UtcNow)) != clean) return false;
                await clean;
                return true;
            }
            catch (CoreBusyException) { /* a stop is already running: wait for it below */ }
            catch (Exception) { return Ended(); }
        }
        while (DateTime.UtcNow < deadline)
        {
            if (Ended()) return true;
            await Task.Delay(500);
        }
        return false;
    }

    async void OnClosing(Microsoft.UI.Windowing.AppWindow sender, Microsoft.UI.Windowing.AppWindowClosingEventArgs args)
    {
        if (_closeApproved) return;
        if (!IsLibrary) { args.Cancel = true; await CloseMachineWindowAsync(); return; }
        if (_quitting) { args.Cancel = true; return; } // one prompt at a time, even if closed again while powering off
        if (MachineSettingsDialog.AskToQuit is { } stopCopy)
        {
            args.Cancel = true;
            _quitting = true;
            try { if (!await stopCopy()) return; }
            finally { _quitting = false; }
            Close();
            return;
        }
        if (_installs.Values.Any(InstallRunning) && !_installQuitApproved)
        {
            args.Cancel = true;
            _quitting = true;
            try
            {
                if (!await ConfirmStopInstallsAsync()) return;
                _installQuitApproved = true;
                foreach (var w in _installs.Values.Where(InstallRunning).ToList()) await w.StopAndCloseAsync();
            }
            finally { _quitting = false; }
            Close();
            return;
        }
        var up = Up(); // live state, so only machines that are up right now are named
        if (up.Count == 0 || !_settings.ConfirmQuitWithRunningMachines) { PrepareQuit(); _recheck?.Stop(); Display.Detach(); return; }
        args.Cancel = true;
        _quitting = true;
        try
        {
            var answer = await AskAsync(new OrigamiAlertKind.QuitRunning(up.Select(m => m.Name).ToArray()));
            if (answer is null or { Role: ButtonRole.Cancel }) return;
            if (answer.Role == ButtonRole.Destructive && !await PowerOffAll(up)) return;
            _closeApproved = true;
            PrepareQuit();
            _recheck?.Stop();
            Display.Detach();
            Close();
        }
        finally { _quitting = false; }
    }

    /// <summary>Keeps the selection and the running machines' windows for the next launch, then closes the machine windows.</summary>
    void PrepareQuit()
    {
        SyncWorkspace(_core.Machines());
        SaveWorkspace();
        s_quitting = true;
        foreach (var w in s_windows.Values.Where(w => !w.IsLibrary).ToList()) w.CloseWithoutAsking();
    }

    /// <summary>Powers machines off one at a time behind a progress panel; on a failure, offers Force Quit. False cancels the quit.</summary>
    async Task<bool> PowerOffAll(List<MachineSummary> machines)
    {
        bool Ended(MachineSummary m) => _core.Machines().All(x => x.Key != m.Key || x.State is MachineState.Stopped or MachineState.Exited);
        var todo = machines.Where(m => !Ended(m)).ToList();
        if (todo.Count == 0) return true; // everything ended already: no panel
        var text = new TextBlock { TextWrapping = TextWrapping.Wrap };
        var panel = new ContentDialog
        {
            XamlRoot = Root.XamlRoot, Title = Ui.T(OrigamiUiString.PoweringOff),
            Content = new StackPanel { Spacing = 12, Children = { text, new ProgressBar { IsIndeterminate = true } } },
        };
        var shown = ShowDialogAsync(panel);
        var failed = new List<MachineSummary>();
        try
        {
            foreach (var m in todo)
            {
                text.Text = OrigamiFfiMethods.OrigamiPowerOffProgress(m.Name, false);
                if (Ended(m)) continue; // ended meanwhile
                if (!await StopClean(m)) failed.Add(m);
            }
        }
        finally
        {
            panel.Hide(); // always closed, whatever happened above
            await shown;  // the next dialog opens only after this one has closed
        }
        if (failed.Count == 0) return true;
        var answer = await AskAsync(new OrigamiAlertKind.PowerOffFailed(failed.Select(m => m.Name).ToArray()));
        if (answer is null or { Role: ButtonRole.Cancel }) return false;
        foreach (var m in failed) await RunAsync(() => _core.ForceQuitAsync(m.Key));
        return true;
    }
}
