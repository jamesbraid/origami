// Lists machines, creates and starts one on the fake engine, and receives an
// event. Exits non-zero on the first failure.
using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Threading;
using uniffi.origami_ffi;

internal sealed class Recorder : OrigamiObserver
{
    private readonly object gate = new();
    private readonly List<OrigamiEvent> events = new();

    public void OnEvent(OrigamiEvent @event)
    {
        lock (gate)
        {
            events.Add(@event);
            Monitor.PulseAll(gate);
        }
    }

    public bool Wait(Func<OrigamiEvent, bool> match, int timeoutMs = 10_000)
    {
        var deadline = DateTime.UtcNow.AddMilliseconds(timeoutMs);
        lock (gate)
        {
            while (!events.Any(match))
            {
                var left = deadline - DateTime.UtcNow;
                if (left <= TimeSpan.Zero || !Monitor.Wait(gate, left)) return events.Any(match);
            }
            return true;
        }
    }
}

internal static class Program
{
    private static void Expect(bool condition, string what)
    {
        if (!condition)
        {
            Console.Error.WriteLine($"expected {what}");
            Environment.Exit(1);
        }
    }

    private static int Main()
    {
        var root = Path.Combine(Path.GetTempPath(), $"origami-cs-test-{Environment.ProcessId}");
        Directory.CreateDirectory(root);
        var prom = Path.Combine(root, "prom.bin");
        File.WriteAllBytes(prom, new byte[16]);

        var recorder = new Recorder();
        var core = new OrigamiCore(root, recorder);
        Expect(core.ListMachines().Length == 0, "an empty library");
        Expect(core.Engines().First().Id == "fake", "the fake engine");
        Expect(core.Versions().First().Version == OrigamiFfiMethods.OrigamiAppVersion(), "the app first in the versions");
        var groups = OrigamiFfiMethods.OrigamiDiagnosticsGroups(core.VersionText(), core.HostText(), null);
        Expect(groups.Select(g => g.Title).SequenceEqual(new[] { "Versions", "This computer" }), "Diagnostics opens with the versions and this computer");
        Expect(OrigamiFfiMethods.OrigamiDiagnosticsText(groups).Contains("\n\nThis computer\n"), "the groups read as one report");
        Expect(OrigamiFfiMethods.OrigamiComponentLines("A 1\nB 2\nWindows 11, arm64\n") == "A 1\nB 2\n", "About lists the parts without the system");
        Expect(core.Commands().Any(c => c.Id == "machine.start"), "a Start command");

        var create = core.CreateMachine(new OrigamiCreateRequest("alpha", "fake.1", null, null, prom, null, null, new OrigamiSystemDisk.Empty(1), null));
        Expect(create.Wait(10_000) is OrigamiOperationState.Succeeded, "the machine is created");
        var machines = core.ListMachines();
        Console.WriteLine("machines: " + string.Join(", ", machines.Select(m => m.Name)));
        Expect(machines.Length == 1 && machines[0].Name == "alpha", "alpha in the list");

        var key = machines[0].Key;
        var stopped = core.OpenMachine(key);
        stopped.ApplyChange(new OrigamiChange.SetConsole("ttyS1"));
        stopped.SetNetwork(OrigamiNetworkMode.Tap, "tap0", null, null);
        Expect(stopped.Settings().Network.Device == "tap0", "the tap device kept");
        Expect(OrigamiFfiMethods.OrigamiHostNetworkModes().Count() == 4, "four network modes");
        Expect(OrigamiFfiMethods.OrigamiSuggestShareName("/x/My Code") == "My-Code", "a share name from a folder");
        Expect(OrigamiFfiMethods.OrigamiStateLabel(OrigamiShownState.Running).Word == "Running", "a state word from the core");
        Expect(OrigamiFfiMethods.OrigamiShortcutGroups(OrigamiPlatform.Windows)[0].Title == "Mouse", "the release keys lead the shortcuts");
        Expect(stopped.Settings().ConsolePort == "ttyS1", "the console line chosen");
        Expect(stopped.Settings().DiskTarget?.Target == 2, "an empty system disk at target 1");
        Expect(stopped.DriveOs("system") is null, "a blank disk is not recognised");
        Expect(core.InstallPlan(key) is null, "no install setup yet");
        Expect(OrigamiFfiMethods.OrigamiInstallReleases()[0].Release == "6.5.30", "the newest release first");
        Expect(new OrigamiInstallFlow(null).Step() == OrigamiInstallStep.Release, "a new assistant starts at Release");
        Expect(!new OrigamiInstallFlow(null).Automatic(), "a screen console is guided");
        Expect(stopped.BootConsole() is OrigamiBootConsole.Serial, "a headless machine prints on serial");
        var machine = core.StartMachine(key);
        Expect(machine.View().State == OrigamiMachineState.Running, "a running machine");
        Expect(recorder.Wait(e => e.Machine == key && e.Kinds.Contains(OrigamiEventKind.State)), "a state event");
        var diagnostics = machine.DiagnosticsReport("Running", 3, 2);
        Expect(diagnostics.Text.Contains("Resets:") && diagnostics.Text.Contains("Machine folder:"), "the machine's rows");
        Expect(diagnostics.Folded?.Title == "Command line" && diagnostics.Folded.Text.StartsWith("fake-engine "), "the command line is folded");

        core.FakeAdvanceFrame(key);
        Expect(recorder.Wait(e => e.Machine == key && e.Kinds.Contains(OrigamiEventKind.Display)), "a display event");

        try
        {
            core.OpenMachine("no-such-machine");
            Expect(false, "NotFound for an unknown machine");
        }
        catch (CoreException.NotFound)
        {
        }

        // An older machine file is listed as needing an upgrade, and upgrading says so.
        Directory.CreateDirectory(Path.Combine(root, "old"));
        File.WriteAllText(Path.Combine(root, "old", "machine.toml"),
            "format = 4\n[machine]\nmodel = \"origin200\"\ntopology = \"origin200\"\npopulation = [1]\nnodes = 1\ncpus_per_node = 1\nmemory_per_node = \"256MiB\"\n");
        var old = core.ListMachines().First(m => m.Name == "old");
        Expect(old.NeedsUpgrade, "the older machine needs an upgrade");
        Expect(core.UpgradeMachine(old.Key).Any(l => l.Kind == OrigamiLineKind.Result), "the upgrade reports");
        core.Shutdown();
        Console.WriteLine("ok");
        return 0;
    }
}
