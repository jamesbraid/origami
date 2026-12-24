using uniffi.origami_ffi;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Origami.Logic;

namespace Origami.App;

/// <summary>One machine's settings as pages: a navigation list, each laid out as Fluent settings rows. Edits apply at once and the page is rebuilt
/// from the file; a running machine shows its hardware pages locked, with the core's line and a Power off button.</summary>
public static class MachineSettingsDialog
{
    /// <summary>The pages in the order every app lists them; the words are the core's.</summary>
    public static IReadOnlyList<(string Id, string Title, string Glyph)> Pages() => new[]
    {
        ("general", Ui.T(OrigamiUiString.General), ""),
        ("processor", Labels.Settings.ProcessorMemory, ""),
        ("modules", Ui.T(OrigamiUiString.Modules), "\uE74C"),
        ("graphics", Labels.Settings.Graphics, ""),
        ("drives", Labels.Settings.Drives, ""),
        ("network", Labels.Settings.Network, ""),
        ("shares", Labels.Settings.SharedFolders, ""),
        ("startup", Labels.Settings.StartupFirmware, ""),
        ("input", Ui.T(OrigamiUiString.Input), ""),
    };

    /// <summary>The open dialog's page list, for the self-test.</summary>
    public static NavigationView? Current { get; private set; }

    /// <summary>Done once the core has said whether the open dialog's machine has a Modules page, for the self-test.</summary>
    public static Task ModulesOffered { get; private set; } = Task.CompletedTask;

    /// <summary>While drives are copied, asks on the page whether to stop that and quit, and stops it on a yes. No other dialog can open over this one.</summary>
    public static Func<Task<bool>>? AskToQuit { get; private set; }

    public static async Task ShowAsync(MainWindow host, ICoreClient core, string key, string name, string? page = null)
    {
        var body = new StackPanel { Spacing = 8 };
        var locked = new Grid { ColumnSpacing = 12, Visibility = Visibility.Collapsed, Padding = new Thickness(24, 8, 24, 8) };
        locked.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        locked.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        var lockText = new TextBlock { Text = Ui.T(OrigamiUiString.PowerOffToChangeHardwareSettings), VerticalAlignment = VerticalAlignment.Center, TextWrapping = TextWrapping.Wrap, Foreground = Ui.Secondary };
        var lockOff = new Button { Content = Ui.T(OrigamiUiString.PowerOff) };
        AutomationProperties.SetAutomationId(lockText, "settings.locked");
        AutomationProperties.SetAutomationId(lockOff, "settings.locked.poweroff");
        Grid.SetColumn(lockOff, 1);
        locked.Children.Add(lockText); locked.Children.Add(lockOff);
        var note = new InfoBar { IsOpen = false, IsClosable = true, Severity = InfoBarSeverity.Error };
        AutomationProperties.SetAutomationId(note, "settings.error");

        var nav = new NavigationView
        {
            PaneDisplayMode = NavigationViewPaneDisplayMode.Left, IsBackButtonVisible = NavigationViewBackButtonVisible.Collapsed,
            IsSettingsVisible = false, IsPaneToggleButtonVisible = false, OpenPaneLength = 220, Height = 440, Width = 720,
        };
        foreach (var (id, title, glyph) in Pages())
        {
            var item = new NavigationViewItem { Content = title, Tag = id, Icon = new FontIcon { Glyph = glyph } };
            if (id == "modules") item.Visibility = Visibility.Collapsed;
            AutomationProperties.SetAutomationId(item, "settings.page." + id);
            nav.MenuItems.Add(item);
        }
        var scroll = new ScrollViewer { Content = body, Padding = new Thickness(24, 8, 24, 8), VerticalScrollBarVisibility = ScrollBarVisibility.Auto };
        // The locked line sits above the page, where it cannot be pushed out of the dialog's height.
        var shell = new Grid { RowDefinitions = { new RowDefinition { Height = GridLength.Auto }, new RowDefinition { Height = new GridLength(1, GridUnitType.Star) } } };
        shell.Children.Add(locked);
        Grid.SetRow(scroll, 1);
        shell.Children.Add(scroll);
        nav.Content = shell;
        var dlg = new ContentDialog { XamlRoot = host.XamlRootForTest, Title = name, Content = nav, CloseButtonText = Ui.T(OrigamiUiString.Done), DefaultButton = ContentDialogButton.Close };
        dlg.Resources["ContentDialogMaxWidth"] = 760.0;

        List<(string Text, string? Copy)> notes = new(); // advice an edit returned, shown once on the next rebuild
        (string Dir, string Name)? sharing = null; // a folder picked and waiting for its name
        bool bridgedOpen = false; // Bridged chosen but not applied: the core needs its device with the mode
        ImagePanel? adding = null; // an image being added, shown inline: a ContentDialog cannot open another
        (OrigamiAlertKind Kind, Action Yes)? asking = null; // something about to be removed or copied or a start with stand-ins, asked inline for the same reason
        CancellationTokenSource? copying = null; // drives being copied for a move, which the dialog stays open for

        ModulePane? changed = null; // the Modules page with what the last change left or why it was refused, shown once
        ModuleEntry? module = null; // a module being added or changed, and a cable being added, inline for the same reason
        bool cabling = false;

        string PageNow() => (nav.SelectedItem as NavigationViewItem)?.Tag as string ?? "general";
        void ShowNote(string text) { note.Message = text; note.IsOpen = true; }

        var built = 0; // the page can change while the engines are asked

        // The Modules page is there only for a machine whose engine can change its modules, or to say why that cannot be read.
        async Task OfferModules()
        {
            var item = nav.MenuItems.OfType<NavigationViewItem>().First(i => (string)i.Tag == "modules");
            try { item.Visibility = await core.ModulePaneAsync(key) is null ? Visibility.Collapsed : Visibility.Visible; }
            catch (Exception) { item.Visibility = Visibility.Visible; }
        }

        async Task Rebuild()
        {
            var mine = ++built;
            MachineSettings s; MachineState state;
            try { s = await core.SettingsAsync(key); state = core.Status(key).State; }
            catch (Exception e) { if (mine == built) { body.Children.Clear(); body.Children.Add(Text(core.ProblemOf(e).Message)); } return; }
            if (mine != built) return;
            var ok = MachineSettingsRules.Editable(state);
            // Every edit goes through here: apply off the UI thread, show the core's refusal, else rebuild from the file.
            async void Apply(MachineChange c)
            {
                try { notes = MachineSettingsRules.Notes(await core.ApplyChangeAsync(key, c)); await Rebuild(); }
                catch (Exception e) { ShowNote(core.ProblemOf(e).Message); await Rebuild(); }
            }
            body.Children.Clear();
            var page = PageNow();
            locked.Visibility = !ok && (page is "processor" or "modules" or "drives" or "network" or "shares" or "startup" || page is "graphics" && s.HostGpu is not null) ? Visibility.Visible : Visibility.Collapsed;
            body.Children.Add(note);
            foreach (var (text, copy) in notes)
            {
                if (copy is null) body.Children.Add(Text(text));
                else body.Children.Add(Row(text, null, Button(Ui.T(OrigamiUiString.Copy), "settings.notecopy", true, () => { CopyText(copy); return Task.CompletedTask; })));
            }
            notes = new();

            switch (page)
            {
                case "general":
                    body.Children.Add(Row(Ui.T(OrigamiUiString.Name), null, Value(name)));
                    foreach (var c in core.Machines().FirstOrDefault(m => m.Key == key)?.Cards ?? new List<SummaryCard>())
                        body.Children.Add(Row(c.Title, null, Value(c.Value)));
                    await Engines(s, ok, () => mine == built);
                    break;
                case "processor":
                    body.Children.Add(Row(Ui.T(OrigamiUiString.Processor), null, Value($"{s.Processor} {s.ProcessorPart}")));
                    if (s.Nodes > 1) body.Children.Add(Row(Ui.T(OrigamiUiString.Nodes), null, Value(s.Nodes.ToString())));
                    body.Children.Add(Row(Ui.T(OrigamiUiString.ProcessorsPerNode), null, Combo("settings.cpus", s.CpusAllowed.Select(c => c.ToString()).ToList(), s.CpusAllowed.ToList().IndexOf(s.CpusPerNode), ok,
                        i => Apply(new MachineChange.SetCpus(s.CpusAllowed[i])))));
                    body.Children.Add(Row(Ui.T(OrigamiUiString.MemoryPerNode), null, Combo("settings.memory", s.MemoryAllowed.Select(m => m + " MiB").ToList(), s.MemoryAllowed.ToList().IndexOf(s.MemoryMiB), ok,
                        i => Apply(new MachineChange.SetMemory(s.MemoryAllowed[i])))));
                    break;
                case "modules":
                    await Modules(ok, () => mine == built);
                    break;
                case "graphics":
                    if (s.HostGpu is { } gpu)
                    {
                        // Takes effect at the next start, as the caption says.
                        var sw = new ToggleSwitch { IsOn = gpu, IsEnabled = ok, OnContent = "", OffContent = "" };
                        var gpuTitle = Ui.T(OrigamiUiString.GpuAcceleratedGraphics);
                        AutomationProperties.SetAutomationId(sw, "settings.gpu");
                        AutomationProperties.SetName(sw, gpuTitle);
                        sw.Toggled += (_, _) => { if (sw.IsOn != gpu) Apply(new MachineChange.SetHostGpu(sw.IsOn)); };
                        body.Children.Add(Row(gpuTitle, Ui.T(OrigamiUiString.DrawsThisMachinesGraphicsOnYourGpu), sw));
                    }
                    foreach (var p in s.Pipes) body.Children.Add(Row($"{Ui.T(OrigamiUiString.Graphics)} {p.Slot}", null, Value($"{p.Product} ({p.Family})")));
                    break;
                case "drives":
                    await DrivesPage(s, ok, Apply);
                    break;
                case "network":
                    NetworkPage(s, ok, Apply);
                    break;
                case "shares":
                    SharesPage(s, ok, Apply);
                    break;
                case "startup":
                    {
                        body.Children.Add(Row(Ui.T(OrigamiUiString.ConsoleSerialLine), Ui.T(OrigamiUiString.TheConsoleUsesThisLine), Combo("settings.console", s.ConsoleLines.Select(l => l.Label).ToList(),
                            s.ConsoleLines.ToList().FindIndex(l => l.Name == s.ConsolePort), ok, i => Apply(MachineSettingsRules.SetConsoleTo(s.ConsoleLines[i])))));
                        var row = Row(Ui.T(OrigamiUiString.StartupMessagesOn), null, Value(await core.StartupValueAsync(key), "settings.startup"));
                        body.Children.Add(row);
                        break;
                    }
                case "input":
                    {
                        var modes = new RadioButtons { Header = Ui.T(OrigamiUiString.Pointer) };
                        modes.Items.Add(Ui.T(OrigamiUiString.FollowMyMouse));
                        modes.Items.Add(Ui.T(OrigamiUiString.CaptureOnClick));
                        modes.SelectedIndex = host.PointerModeFor(key) == PointerMode.Capture ? 1 : 0;
                        AutomationProperties.SetAutomationId(modes, "settings.pointer");
                        modes.SelectionChanged += (_, _) => host.SetPointerMode(key, modes.SelectedIndex == 1 ? PointerMode.Capture : PointerMode.Follow);
                        body.Children.Add(Card(modes));
                        var release = OrigamiFfiMethods.OrigamiShortcutGroups(OrigamiPlatform.Windows).First().Items.First();
                        body.Children.Add(Row(release.Label, null, Value(release.Keys)));
                        break;
                    }
            }
        }

        // ---- the pages with more than rows ----

        // The engines, with why each one that cannot run the machine cannot. Choosing one applies at once.
        async Task Engines(MachineSettings s, bool ok, Func<bool> current)
        {
            if (!ok) { body.Children.Add(Row(Ui.T(OrigamiUiString.Engine), null, Value(s.Engine))); return; }
            IReadOnlyList<EngineChoice> engines;
            try { engines = await core.EngineChoicesAsync(key); } catch (Exception e) { if (current()) body.Children.Add(Problem(core.ProblemOf(e).Message)); return; }
            if (!current()) return;
            async void Move(EngineChoice to)
            {
                nav.IsEnabled = false;
                try { await core.SetEngineAsync(key, to.Id); } catch (Exception e) { ShowNote(core.ProblemOf(e).Message); }
                nav.IsEnabled = true;
                await Rebuild();
                await OfferModules();
            }
            async void CopyAndMove(EngineChoice to)
            {
                var items = nav.MenuItems.OfType<NavigationViewItem>().ToList();
                items.ForEach(i => i.IsEnabled = false);
                var bar = new ProgressBar { Minimum = 0, Maximum = 1 };
                var line = new TextBlock();
                copying = new CancellationTokenSource();
                body.Children.Clear();
                body.Children.Add(Heading(Ui.T(OrigamiUiString.CopyTheDisksAndMove)));
                body.Children.Add(bar); body.Children.Add(line);
                var question = new StackPanel();
                TaskCompletionSource<bool>? quit = null;
                var quitting = false;
                AskToQuit = () =>
                {
                    quit ??= new TaskCompletionSource<bool>();
                    question.Children.Clear();
                    question.Children.Add(Question(new OrigamiAlertKind.QuitCopying(new[] { name }), yes =>
                    {
                        question.Children.Clear();
                        if (yes) { quitting = true; copying?.Cancel(); }
                        else { quit?.TrySetResult(false); quit = null; }
                        return Task.CompletedTask;
                    }));
                    return quit.Task;
                };
                var (done, preset) = (dlg.CloseButtonStyle, dlg.DefaultButton);
                (dlg.CloseButtonStyle, dlg.DefaultButton) = (new Style(typeof(Button)) { Setters = { new Setter(Control.IsEnabledProperty, false) } }, ContentDialogButton.None);
                body.Children.Add(Button(Ui.T(OrigamiUiString.Cancel), "settings.fold.cancel", true, () => { copying?.Cancel(); return Task.CompletedTask; }));
                body.Children.Add(question);
                var progress = new Progress<CopyProgress>(p => { bar.Value = p.Fraction; line.Text = p.Text; });
                try { await core.FoldAndMoveAsync(key, to, progress, copying.Token); }
                catch (OperationCanceledException) { }
                catch (Exception e) { ShowNote(core.ProblemOf(e).Message); }
                copying = null;
                AskToQuit = null;
                if (quitting) dlg.Hide();
                quit?.TrySetResult(quitting);
                if (quitting) return;
                (dlg.CloseButtonStyle, dlg.DefaultButton) = (done, preset);
                items.ForEach(i => i.IsEnabled = true);
                await Rebuild();
                await OfferModules();
            }
            body.Children.Add(Heading(Ui.T(OrigamiUiString.Engine)));
            foreach (var engine in engines)
            {
                var tools = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
                if (engine.StandIns.Count > 0)
                    tools.Children.Add(Button(Ui.T(OrigamiUiString.StartWithStandIns), "settings.stand-ins." + engine.Id, true, async () =>
                    {
                        asking = (new OrigamiAlertKind.StandIns(engine.Name, engine.StandIns.Select(p => p.Title).ToArray(), !engine.Current), () => { dlg.Hide(); _ = host.StartAsync(key, engine); });
                        await Rebuild();
                    }));
                if (engine.Drives.Count > 0)
                    tools.Children.Add(Button(Ui.T(OrigamiUiString.CopyTheDisksAndMove), "settings.fold." + engine.Id, true, async () =>
                    {
                        asking = (new OrigamiAlertKind.FoldDrives(engine.Name, engine.Drives.Select(d => d.Title).ToArray()), () => CopyAndMove(engine));
                        await Rebuild();
                    }));
                var pick = new RadioButton { GroupName = "settings.engine", IsChecked = engine.Current, IsEnabled = engine.Selectable, MinWidth = 0 };
                AutomationProperties.SetAutomationId(pick, "settings.engine." + engine.Id);
                AutomationProperties.SetName(pick, engine.Name);
                pick.Checked += (_, _) => { if (!engine.Current) Move(engine); };
                tools.Children.Add(pick);
                body.Children.Add(Row(engine.Name, string.Join("\n", engine.Notes), tools));
            }
            Ask();
        }

        async Task Modules(bool ok, Func<bool> current)
        {
            ModulePane? pane;
            try { pane = changed ?? await core.ModulePaneAsync(key); } catch (Exception e) { if (current()) body.Children.Add(Problem(core.ProblemOf(e).Message)); return; }
            changed = null;
            if (pane is null || !current()) return;
            async Task Change(ModuleAction action)
            {
                (module, cabling) = (null, false);
                nav.IsEnabled = false;
                try { changed = await core.ChangeModulesAsync(key, action); } catch (Exception e) { ShowNote(core.ProblemOf(e).Message); }
                nav.IsEnabled = true;
                await Rebuild();
            }
            Button Remove(string label, string id, Func<Task> remove)
            {
                var b = Button(Ui.T(OrigamiUiString.Remove), id, ok, remove);
                AutomationProperties.SetName(b, label);
                return b;
            }
            if (pane.Problem is { } problem) body.Children.Add(Problem(problem));
            foreach (var left in pane.Notes) body.Children.Add(Text(left));
            body.Children.Add(Heading(Ui.T(OrigamiUiString.Modules)));
            foreach (var m in pane.Modules)
            {
                var change = Button(Ui.T(OrigamiUiString.ChangeModule), "settings.module.change." + m.At, ok, async () => { module = new ModuleEntry(m.At, m.Kind, m.At, m.Counts); await Rebuild(); });
                body.Children.Add(Row(m.Title, m.Detail, new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, Children = { change, Remove(m.Remove, "settings.module.remove." + m.At, async () =>
                {
                    asking = (new OrigamiAlertKind.RemoveModule(m.Title, (uint)m.Processors, (uint)m.Cables, m.Remembers), async () => await Change(new ModuleAction.Remove(m.At)));
                    await Rebuild();
                }) } }, m.Refused));
                if (module?.From == m.At) body.Children.Add(ModuleCard(pane, module, ok, Change));
            }
            if (module is { From: null }) body.Children.Add(ModuleCard(pane, module, ok, Change));
            else body.Children.Add(Button(Ui.T(OrigamiUiString.AddAModule), "settings.module.add", ok, async () => { module = new ModuleEntry(null, pane.Kinds[0].Id, "", ""); await Rebuild(); }));
            body.Children.Add(Heading(Ui.T(OrigamiUiString.Cables)));
            foreach (var c in pane.Cables)
                body.Children.Add(Row(c.Title, c.Detail, Remove(c.Remove, "settings.cable.remove." + c.One, () => Change(new ModuleAction.Disconnect(c.One, c.Other))), c.Refused));
            if (cabling)
            {
                var one = new ComboBox { Header = Ui.T(OrigamiUiString.CableFrom), ItemsSource = pane.FreePorts, MinWidth = 160 };
                var other = new ComboBox { Header = Ui.T(OrigamiUiString.CableTo), ItemsSource = pane.FreePorts, MinWidth = 160 };
                var add = Button(Ui.T(OrigamiUiString.Add), "settings.cable.done", false, () => Change(new ModuleAction.Connect((string)one.SelectedItem, (string)other.SelectedItem)));
                foreach (var end in new[] { one, other }) end.SelectionChanged += (_, _) => add.IsEnabled = ok && one.SelectedItem is not null && other.SelectedItem is not null;
                var cancel = Button(Ui.T(OrigamiUiString.Cancel), "settings.cable.cancel", true, async () => { cabling = false; await Rebuild(); });
                body.Children.Add(Card(new StackPanel { Spacing = 8, Children = { new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, Children = { one, other } }, new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, Children = { add, cancel } } } }));
            }
            else body.Children.Add(Button(Ui.T(OrigamiUiString.AddACable), "settings.cable.add", ok && pane.CanAddCable, async () => { cabling = true; await Rebuild(); }));
            if (!pane.StandardCables) body.Children.Add(Button(Ui.T(OrigamiUiString.UseTheStandardCables), "settings.cable.standard", ok, () => Change(new ModuleAction.StandardCables())));
            Ask();
        }

        // The fields of a module being added or changed. One type is not changed into another.
        Border ModuleCard(ModulePane pane, ModuleEntry entry, bool ok, Func<ModuleAction, Task> change)
        {
            var isNew = entry.From is null;
            var kinds = pane.Kinds.Where(k => isNew || k.Id == entry.Kind).ToList();
            var kind = new ComboBox { Header = Ui.T(OrigamiUiString.TypeLabel), ItemsSource = kinds.Select(k => k.Name).ToList(), SelectedIndex = 0, MinWidth = 160 };
            var at = new TextBox { Header = Ui.T(OrigamiUiString.ModuleLocation), Text = entry.At };
            var counts = new TextBox { Header = Ui.T(OrigamiUiString.ProcessorsOnEachNodeBoard), Text = entry.Counts };
            AutomationProperties.SetAutomationId(kind, "settings.module.type");
            AutomationProperties.SetAutomationId(at, "settings.module.at");
            AutomationProperties.SetAutomationId(counts, "settings.module.processors");
            ModuleEntry Entered() => new(entry.From, kinds[kind.SelectedIndex].Id, at.Text, counts.Text);
            var done = Button(Ui.T(isNew ? OrigamiUiString.Add : OrigamiUiString.Save), "settings.module.done", false, () => change(new ModuleAction.Save(Entered())));
            void Check()
            {
                counts.Visibility = kinds[kind.SelectedIndex].HasBoards ? Visibility.Visible : Visibility.Collapsed;
                done.IsEnabled = ok && core.ModuleComplete(kinds[kind.SelectedIndex], Entered());
            }
            kind.SelectionChanged += (_, _) => Check();
            at.TextChanged += (_, _) => Check();
            counts.TextChanged += (_, _) => Check();
            Check();
            var cancel = Button(Ui.T(OrigamiUiString.Cancel), "settings.module.cancel", true, async () => { module = null; await Rebuild(); });
            return Card(new StackPanel { Spacing = 8, Children = { kind, at, counts, new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, Children = { done, cancel } } } });
        }

        // The question in hand, inline: a ContentDialog cannot open another.
        void Ask()
        {
            if (asking is not { } ask) return;
            body.Children.Add(Question(ask.Kind, async yes =>
            {
                asking = null;
                if (yes) ask.Yes(); else await Rebuild();
            }));
        }

        Border Question(OrigamiAlertKind kind, Func<bool, Task> then)
        {
            var (alert, buttons) = Ui.Alert(kind);
            var answers = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
            foreach (var b in buttons)
            {
                var yes = b.Role == ButtonRole.Destructive;
                var answer = Button(b.Label, yes ? "settings.confirm.yes" : "settings.confirm.cancel", true, () => then(yes));
                if (yes && Ui.Destructive is { } bad) answer.Style = bad;
                answers.Children.Add(answer);
            }
            return Card(new StackPanel { Spacing = 8, Children = { Heading(alert.Title), Text(alert.Body), answers } });
        }

        async Task DrivesPage(MachineSettings s, bool ok, Action<MachineChange> apply)
        {
            IReadOnlyList<DriveRow> rows = Array.Empty<DriveRow>();
            try { rows = await core.DriveRowsAsync(key); } catch (Exception e) { ShowNote(core.ProblemOf(e).Message); }
            async void Media(string drive, string? image)
            {
                try { await core.ChangeMediaAsync(key, drive, image); await Rebuild(); }
                catch (Exception e) { ShowNote(core.ProblemOf(e).Message); }
            }
            foreach (var r in rows)
            {
                var kind = s.Drives.FirstOrDefault(d => d.Name == r.Name)?.Kind;
                var tools = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
                if (kind == "cdrom")
                {
                    // A CD changes while the machine runs, unlike the rest of the page.
                    tools.Children.Add(Button(Ui.T(OrigamiUiString.ChangeCd), "settings.cd.change." + r.Name, true, async () => { if (await PathPicker.PickFileAsync() is { } p) Media(r.Name, p); }));
                    tools.Children.Add(Button(Ui.T(OrigamiUiString.Eject), "settings.cd.eject." + r.Name, true, () => { Media(r.Name, null); return Task.CompletedTask; }));
                }
                tools.Children.Add(Button(Ui.T(OrigamiUiString.Detach), "settings.detach." + r.Name, ok, async () =>
                {
                    asking = (new OrigamiAlertKind.DetachDrive(r.Title), () => apply(new MachineChange.DetachDrive(r.Name)));
                    await Rebuild();
                }));
                body.Children.Add(Row(r.Title, r.Caption, tools));
            }
            Ask();
            ScsiAddress? diskTarget = ok ? s.DiskTarget : null, cdTarget = ok ? s.CdTarget : null;
            var adds = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
            adds.Children.Add(Button(Ui.T(OrigamiUiString.AddADiskImage), "settings.addimage", diskTarget is not null, async () =>
            {
                var picked = new ImagePanel(core, key);
                await picked.ChooseAsync();
                adding = picked.Choice.Path is null ? null : picked;
                await Rebuild();
            }));
            if (!s.Drives.Any(d => d.Kind == "cdrom"))
                adds.Children.Add(Button(Ui.T(OrigamiUiString.InsertACdImage), "settings.insertcd", cdTarget is not null, async () =>
                {
                    if (await PathPicker.PickFileAsync() is { } p) apply(new MachineChange.AttachCd(p, cdTarget!));
                }));
            body.Children.Add(adds);
            if (adding is { } panel)
            {
                var bar = new ProgressBar { Minimum = 0, Maximum = 1, Visibility = Visibility.Collapsed };
                var line = new TextBlock { Visibility = Visibility.Collapsed };
                var copy = new CancellationTokenSource();
                var stop = new Button { Content = Ui.T(OrigamiUiString.Cancel), Visibility = Visibility.Collapsed };
                stop.Click += (_, _) => copy.Cancel();
                AutomationProperties.SetAutomationId(stop, "settings.copycancel");
                var go = Button("Add disk", "settings.adddisk", panel.Choice.Ready && diskTarget is not null, async () =>
                {
                    var progress = new Progress<CopyProgress>(p => { bar.Visibility = line.Visibility = stop.Visibility = Visibility.Visible; bar.Value = p.Fraction; line.Text = p.Text; });
                    try { await core.ImportDriveAsync(key, panel.Choice.Path!, diskTarget!, panel.Choice.Overlay, panel.Choice.Copy, progress, copy.Token); adding = null; }
                    catch (OperationCanceledException) { adding = null; }
                    catch (Exception e) { ShowNote(core.ProblemOf(e).Message); }
                    await Rebuild();
                });
                panel.Changed += () => go.IsEnabled = panel.Choice.Ready && diskTarget is not null;
                body.Children.Add(Heading("Add a disk image"));
                body.Children.Add(panel.Root);
                body.Children.Add(bar); body.Children.Add(line); body.Children.Add(stop);
                body.Children.Add(go);
            }
        }

        void NetworkPage(MachineSettings s, bool ok, Action<MachineChange> apply)
        {
            var choices = core.NetworkModes();
            var setup = core.HostBridgedSetup();
            static bool IsHost(string mode) => mode is "tap" or "vmnet";
            var at = choices.ToList().FindIndex(c => c.Mode == s.Network.Mode);
            var bridgedAt = choices.ToList().FindIndex(c => IsHost(c.Mode));
            // A chosen Bridged shows as selected while its fields are open, before anything is saved.
            var shown = bridgedOpen ? bridgedAt : at;
            var modes = new RadioButtons { Header = Ui.T(OrigamiUiString.Mode), IsEnabled = ok };
            foreach (var c in choices)
                modes.Items.Add(new StackPanel { Children = { new TextBlock { Text = c.Label }, new TextBlock { Text = c.Detail, TextWrapping = TextWrapping.Wrap, Foreground = Ui.Secondary, Style = (Style)Application.Current.Resources["CaptionTextBlockStyle"] } } });
            modes.SelectedIndex = shown;
            AutomationProperties.SetAutomationId(modes, "settings.network");
            // Rebuilding sets the selection first, so only a later change is an edit.
            modes.SelectionChanged += (_, _) =>
            {
                var i = modes.SelectedIndex;
                if (i < 0 || i == shown) return;
                bridgedOpen = IsHost(choices[i].Mode);
                if (bridgedOpen || i == at) { _ = Rebuild(); return; }
                apply(new MachineChange.SetNetwork(choices[i].Mode));
            };
            body.Children.Add(Card(modes));
            if (shown == bridgedAt && shown >= 0)
            {
                var device = new TextBox { Header = setup.Field, PlaceholderText = setup.Example, IsEnabled = ok, Text = s.Network.Device };
                var share = new TextBox { Header = Ui.T(OrigamiUiString.AddressForSharedFolders), PlaceholderText = setup.ShareExample, IsEnabled = ok, Text = s.Network.ShareAddress ?? "" };
                AutomationProperties.SetAutomationId(device, "settings.bridge.device");
                AutomationProperties.SetAutomationId(share, "settings.bridge.share");
                var help = new StackPanel { Spacing = 6, Children = { Text(setup.Steps) } };
                if (setup.Commands is { } commands) help.Children.Add(Button(Ui.T(OrigamiUiString.Copy), "settings.bridge.copy", true, () => { CopyText(commands); return Task.CompletedTask; }));
                // One edit sets the mode, the device and the share address, so the fields apply when the person leaves them.
                string applied = s.Network.Device + "|" + (s.Network.ShareAddress ?? "");
                void Commit()
                {
                    if (!ok || device.Text.Trim().Length == 0 || device.Text + "|" + share.Text == applied) return;
                    applied = device.Text + "|" + share.Text;
                    apply(new MachineChange.SetNetwork(choices[bridgedAt].Mode, device.Text, share.Text));
                }
                foreach (var box in new[] { device, share })
                {
                    box.LostFocus += (_, _) => Commit();
                    box.KeyDown += (_, e) => { if (e.Key == Windows.System.VirtualKey.Enter) { Commit(); e.Handled = true; } };
                }
                var fields = new StackPanel { Spacing = 8, Children = { device, Caption(setup.FieldNote), share, Caption(setup.ShareNote), new Expander { Header = Ui.T(OrigamiUiString.HowToSetThisUp), Content = help, HorizontalAlignment = HorizontalAlignment.Stretch, HorizontalContentAlignment = HorizontalAlignment.Stretch } } };
                body.Children.Add(Card(fields));
                foreach (var w in s.Network.Warnings) body.Children.Add(Text(w));
            }
            var mac = s.Network.Mac;
            var copyMac = mac is null ? null : Button(Ui.T(OrigamiUiString.Copy), "settings.mac.copy", true, () => { CopyText(mac); return Task.CompletedTask; });
            var macTools = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, Children = { Value(mac ?? "", "settings.mac") } };
            if (copyMac is not null) macTools.Children.Add(copyMac);
            body.Children.Add(Row(Ui.T(OrigamiUiString.EthernetAddress), s.Network.MacNote, macTools));
            if (s.Network.Mode is "user" or "private")
            {
                var subnet = new TextBox { Header = "Private subnet (a /24)", IsEnabled = ok, Text = s.Network.Subnet };
                AutomationProperties.SetAutomationId(subnet, "settings.subnet");
                var advanced = new StackPanel { Spacing = 6, Children = { subnet, Button("Set", "settings.subnet.apply", ok, () => { apply(new MachineChange.SetNetwork(s.Network.Mode, "", null, subnet.Text)); return Task.CompletedTask; }) } };
                body.Children.Add(new Expander { Header = Ui.T(OrigamiUiString.Advanced), Content = advanced, HorizontalAlignment = HorizontalAlignment.Stretch, HorizontalContentAlignment = HorizontalAlignment.Stretch });
            }

            body.Children.Add(Heading(Ui.T(OrigamiUiString.PortForwards)));
            foreach (var f in s.Forwards)
                body.Children.Add(Row($"{f.Name}: {f.Protocol} host {f.HostPort} to guest {f.GuestPort}", null, Button(Ui.T(OrigamiUiString.Remove), "settings.unforward." + f.Name, ok, () => { apply(new MachineChange.RemoveForward(f.Name)); return Task.CompletedTask; })));
            var fname = new TextBox { PlaceholderText = Ui.T(OrigamiUiString.Name), IsEnabled = ok, Width = 120 };
            var proto = new ComboBox { ItemsSource = new[] { "tcp", "udp" }, SelectedIndex = 0, IsEnabled = ok };
            var host_ = new NumberBox { Header = Ui.T(OrigamiUiString.HostPort), Value = 2222, Minimum = 1, Maximum = 65535, IsEnabled = ok };
            var guest = new NumberBox { Header = Ui.T(OrigamiUiString.GuestPort), Value = 22, Minimum = 1, Maximum = 65535, IsEnabled = ok };
            var add = new Button { Content = Ui.T(OrigamiUiString.AddAPortForward), IsEnabled = false };
            void SyncAdd() => add.IsEnabled = ok && MachineSettingsRules.CanAddForward(fname.Text, (int)host_.Value, (int)guest.Value);
            fname.TextChanged += (_, _) => SyncAdd();
            host_.ValueChanged += (_, _) => SyncAdd();
            guest.ValueChanged += (_, _) => SyncAdd();
            add.Click += (_, _) => apply(new MachineChange.AddForward(new Forward(fname.Text.Trim(), (string)proto.SelectedItem, (int)host_.Value, (int)guest.Value)));
            AutomationProperties.SetAutomationId(add, "settings.addforward");
            body.Children.Add(Card(new StackPanel { Spacing = 8, Children = { new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, Children = { fname, proto, host_, guest } }, add } }));
        }

        void SharesPage(MachineSettings s, bool ok, Action<MachineChange> apply)
        {
            var empty = OrigamiFfiMethods.OrigamiEmptyState(OrigamiEmptyKind.NoSharedFolders);
            if (s.Shares.Count == 0 && sharing is null)
            {
                body.Children.Add(new TextBlock { Text = empty.Title, Style = (Style)Application.Current.Resources["SubtitleTextBlockStyle"], HorizontalAlignment = HorizontalAlignment.Center, Margin = new Thickness(0, 24, 0, 0) });
                body.Children.Add(new TextBlock { Text = empty.Sentence, Foreground = Ui.Secondary, HorizontalAlignment = HorizontalAlignment.Center });
            }
            foreach (var sh in s.Shares)
            {
                body.Children.Add(Row(sh.Name, sh.HostDir, Button(Ui.T(OrigamiUiString.StopSharing), "settings.unshare." + sh.Name, ok, () => { apply(new MachineChange.RemoveShare(sh.Name)); return Task.CompletedTask; })));
                if (sh.MountProblem is { } reason)
                {
                    body.Children.Add(Text(reason));
                    if (sh.NeedsAddress) body.Children.Add(Button(Ui.T(OrigamiUiString.SetTheAddressInNetwork), "settings.share.network", true, () => { nav.SelectedItem = nav.MenuItems.OfType<NavigationViewItem>().First(i => (string)i.Tag == "network"); return Task.CompletedTask; }));
                }
                else if (sh.MountLines is { Count: > 0 } lines)
                {
                    var mount = string.Join("\n", lines);
                    var code = new TextBlock { Text = mount, FontFamily = new Microsoft.UI.Xaml.Media.FontFamily("Cascadia Mono, Consolas"), IsTextSelectionEnabled = true };
                    AutomationProperties.SetAutomationId(code, "settings.mount." + sh.Name);
                    body.Children.Add(Card(new StackPanel { Spacing = 6, Children = { code, Button(Ui.T(OrigamiUiString.Copy), "settings.mount.copy." + sh.Name, true, () => { CopyText(mount); return Task.CompletedTask; }) } }));
                }
            }
            var pick = new Button { Content = empty.Button, IsEnabled = ok };
            AutomationProperties.SetAutomationId(pick, "settings.share");
            pick.Click += async (_, _) =>
            {
                if (await PathPicker.PickFolderAsync() is { } folder) { sharing = (folder, core.SuggestShareName(folder)); await Rebuild(); }
            };
            body.Children.Add(pick);
            body.Children.Add(Text(Ui.T(OrigamiUiString.RunTheseAsRootIn)));
            if (sharing is { } draft)
            {
                // The name is asked inline: a ContentDialog cannot open another.
                var nameBox = new TextBox { Header = Ui.T(OrigamiUiString.NameInIrix), Text = draft.Name };
                var why = new TextBlock { TextWrapping = TextWrapping.Wrap, Foreground = Ui.ToneBrush(Tone.Critical) };
                var addShare = Button(Ui.T(OrigamiUiString.Add), "settings.share.add", ok, () =>
                {
                    sharing = null;
                    apply(new MachineChange.AddShare(new Share(nameBox.Text, draft.Dir)));
                    return Task.CompletedTask;
                });
                void Check() { var p = core.CheckShareName(nameBox.Text); why.Text = p ?? ""; why.Visibility = p is null ? Visibility.Collapsed : Visibility.Visible; addShare.IsEnabled = ok && p is null; }
                AutomationProperties.SetAutomationId(nameBox, "settings.share.name");
                AutomationProperties.SetAutomationId(why, "settings.share.problem");
                nameBox.TextChanged += (_, _) => Check();
                Check();
                body.Children.Add(Heading(Ui.T(OrigamiUiString.ShareAFolder)));
                body.Children.Add(Card(new StackPanel { Spacing = 8, Children = { nameBox, Text(draft.Dir), why, new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, Children = { addShare, Button(Ui.T(OrigamiUiString.Cancel), "settings.share.cancel", true, async () => { sharing = null; await Rebuild(); }) } } } }));
            }
        }

        nav.SelectionChanged += async (_, _) => { adding = null; sharing = null; asking = null; module = null; cabling = false; note.IsOpen = false; await Rebuild(); };
        lockOff.Click += (_, _) => { dlg.Hide(); host.DispatcherQueue.TryEnqueue(() => host.Invoke("machine.stop")); };
        var want = page ?? "general";
        nav.SelectedItem = nav.MenuItems.OfType<NavigationViewItem>().FirstOrDefault(i => (string)i.Tag == want) ?? (NavigationViewItem)nav.MenuItems[0];
        await Rebuild();
        ModulesOffered = OfferModules();
        Current = nav;
        dlg.Closing += (_, e) => e.Cancel = copying is not null;
        try { await host.ShowDialogAsync(dlg); }
        finally { Current = null; }
    }

    // ---- Fluent settings rows ----

    /// <summary>A card: the control on the card fill with the system card border, as a Settings app group is drawn.</summary>
    static Border Card(UIElement content) => new()
    {
        Child = content, Padding = new Thickness(16, 12, 16, 12), CornerRadius = new CornerRadius(Tokens.Radius.Control),
        Background = Ui.CardFill, BorderBrush = Ui.CardStroke, BorderThickness = new Thickness(1),
    };

    /// <summary>A settings row: the title and an optional caption on the left, in red where it is a refusal, the control on the right.</summary>
    static Border Row(string title, string? caption, FrameworkElement control, bool refused = false)
    {
        var text = new StackPanel { Spacing = 2, VerticalAlignment = VerticalAlignment.Center, Children = { new TextBlock { Text = title, TextWrapping = TextWrapping.Wrap } } };
        if (!string.IsNullOrEmpty(caption))
            text.Children.Add(new TextBlock { Text = caption, TextWrapping = TextWrapping.Wrap, Foreground = refused ? Ui.ToneBrush(Tone.Critical) : Ui.Secondary, Style = (Style)Application.Current.Resources["CaptionTextBlockStyle"] });
        var g = new Grid { ColumnSpacing = 16, ColumnDefinitions = { new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) }, new ColumnDefinition { Width = GridLength.Auto } } };
        g.Children.Add(text);
        Grid.SetColumn(control, 1);
        control.VerticalAlignment = VerticalAlignment.Center;
        g.Children.Add(control);
        return Card(g);
    }

    static TextBlock Value(string text, string? id = null)
    {
        var t = new TextBlock { Text = text, Foreground = Ui.Secondary, IsTextSelectionEnabled = true, TextWrapping = TextWrapping.Wrap, MaxWidth = 300, TextAlignment = TextAlignment.Right, VerticalAlignment = VerticalAlignment.Center };
        if (id is not null) AutomationProperties.SetAutomationId(t, id);
        return t;
    }

    static void CopyText(string text)
    {
        var pkg = new Windows.ApplicationModel.DataTransfer.DataPackage();
        pkg.SetText(text);
        Windows.ApplicationModel.DataTransfer.Clipboard.SetContent(pkg);
    }

    static Button Button(string text, string id, bool enabled, Func<Task> click)
    {
        var b = new Button { Content = text, IsEnabled = enabled };
        AutomationProperties.SetAutomationId(b, id);
        b.Click += async (_, _) => await click();
        return b;
    }

    static TextBlock Text(string t) => new() { Text = t, TextWrapping = TextWrapping.Wrap };

    static TextBlock Problem(string t) => new() { Text = t, TextWrapping = TextWrapping.Wrap, Foreground = Ui.ToneBrush(Tone.Critical) };

    static TextBlock Caption(string t) => new() { Text = t, TextWrapping = TextWrapping.Wrap, Foreground = Ui.Secondary, Style = (Style)Application.Current.Resources["CaptionTextBlockStyle"] };

    static TextBlock Heading(string t) => new() { Text = t, Style = (Style)Application.Current.Resources["BodyStrongTextBlockStyle"], Margin = new Thickness(0, 12, 0, 0) };

    static ComboBox Combo(string id, List<string> items, int selected, bool enabled, Action<int> changed)
    {
        var c = new ComboBox { ItemsSource = items, SelectedIndex = selected, IsEnabled = enabled, MinWidth = 160 };
        AutomationProperties.SetAutomationId(c, id);
        // Rebuilding sets the selection first, so only a later change is an edit.
        c.SelectionChanged += (_, _) => { if (c.SelectedIndex >= 0 && c.SelectedIndex != selected) changed(c.SelectedIndex); };
        return c;
    }
}
