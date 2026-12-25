namespace Origami.Logic;

public sealed record Forward(string Name, string Protocol, int HostPort, int GuestPort);
/// <summary>A shared folder; <c>MountLines</c> are what to run as root in IRIX, empty when <c>MountProblem</c> says why not.</summary>
public sealed record Share(string Name, string HostDir, IReadOnlyList<string>? MountLines = null, string? MountProblem = null, bool NeedsAddress = false);
/// <summary>Where a drive is; bus 0 is the machine's first.</summary>
public sealed record ScsiAddress(uint Bus, uint Target);

public sealed record Drive(string Name, string Kind, int Bus, int Target, string Image, bool ReadOnly);
public sealed record Pipe(string Slot, string Product, string Family);
public sealed record ConsoleLine(string Name, string Label, bool IsDefault);

/// <summary>A machine's network as its file has it; <c>Mode</c> is user, private, none, tap or vmnet.</summary>
public sealed record NetworkSetting(string Mode, string Device, string? ShareAddress, string Subnet, string? Mac, string MacNote, IReadOnlyList<string> Warnings);

/// <summary>One way to connect a machine that this computer offers.</summary>
public sealed record NetworkChoice(string Mode, string Label, string Detail);

/// <summary>How to set up the host side of Bridged here: the field's label, an example for it, the steps and the commands to copy.</summary>
public sealed record BridgedSetup(string Field, string FieldNote, string Example, string ShareExample, string ShareNote, string Steps, string? Commands);

public enum IdentityField { Id, Address }

/// <summary>What New Machine shows for the machine ID and Ethernet address; <c>Problem</c> is the core's reason it cannot be used, and <c>Field</c> the one it belongs under.</summary>
public sealed record IdentityPreview(uint EmuId, string Mac, bool FromId, string? Problem, IdentityField? Field = null);

/// <summary>A machine ID and an Ethernet address to give a new machine instead of the next free ones.</summary>
public sealed record IdentityRequest(string? EmuId, string? Mac);

/// <summary>What a machine's file says, for the settings sheet.</summary>
public sealed record MachineSettings(
    int Nodes, string Processor, string ProcessorPart,
    int CpusPerNode, IReadOnlyList<int> CpusAllowed,
    int MemoryMiB, IReadOnlyList<int> MemoryAllowed,
    IReadOnlyList<Pipe> Pipes, IReadOnlyList<Drive> Drives,
    NetworkSetting Network, IReadOnlyList<Forward> Forwards, IReadOnlyList<Share> Shares,
    string ConsolePort, IReadOnlyList<ConsoleLine> ConsoleLines,
    /// <summary>The first free place for a disk added in Settings.</summary>
    ScsiAddress? DiskTarget = null,
    /// <summary>Where a CD-ROM drive would go.</summary>
    ScsiAddress? CdTarget = null,
    /// <summary>Whether the machine draws on the host GPU; null where no board it has can.</summary>
    bool? HostGpu = null,
    /// <summary>The engine the machine is on, as a person knows it.</summary>
    string Engine = "");

/// <summary>What one engine makes of a stopped machine, as the core words it. <c>StandIns</c> are the parts a person has to accept its own in place of,
/// and <c>Drives</c> the ones to copy so that it sees their changes, with <c>CopyLabel</c> on the button.</summary>
public sealed record EngineChoice(string Id, string Name, bool Current, bool Selectable, IReadOnlyList<string> Notes, IReadOnlyList<Named> StandIns, IReadOnlyList<Named> Drives, string CopyLabel);
/// <summary>Something with an id, and the title a person knows it by.</summary>
public sealed record Named(string Id, string Title);

/// <summary>The Modules page as the core words it. <c>Problem</c> is why the last change was refused, where no row says it, and <c>Notes</c> what one left behind.</summary>
public sealed record ModulePane(IReadOnlyList<ModuleRow> Modules, IReadOnlyList<CableRow> Cables, IReadOnlyList<ModuleKind> Kinds, IReadOnlyList<string> FreePorts, bool StandardCables, bool CanAddCable, string? Problem, IReadOnlyList<string> Notes);
/// <summary>One module; <c>Detail</c> is the refusal where it is <c>Refused</c>, and <c>Counts</c> the processors on each node board, such as 4,2.
/// <c>Processors</c> and <c>Cables</c> go with it when it is removed.</summary>
public sealed record ModuleRow(string At, string Kind, string Title, string Detail, string Counts, bool Refused, string Remove, int Processors, int Cables, bool Remembers);
public sealed record CableRow(string One, string Other, string Title, string Detail, bool Refused, string Remove);
public sealed record ModuleKind(string Id, string Name, bool HasBoards);
/// <summary>What a person enters for a module; <c>From</c> is where the one being changed is now, null for a new one.</summary>
public sealed record ModuleEntry(string? From, string Kind, string At, string Counts);

/// <summary>One change made on the Modules page.</summary>
public abstract record ModuleAction
{
    public sealed record Save(ModuleEntry Entry) : ModuleAction;
    public sealed record Remove(string At) : ModuleAction;
    public sealed record Connect(string One, string Other) : ModuleAction;
    public sealed record Disconnect(string One, string Other) : ModuleAction;
    public sealed record StandardCables : ModuleAction;
}

/// <summary>One edit to a stopped machine; the core refuses it with Busy while the machine runs.</summary>
public abstract record MachineChange
{
    public sealed record SetCpus(int CpusPerNode) : MachineChange;
    public sealed record SetMemory(int MiB) : MachineChange;
    /// <summary><c>Mode</c> as in <see cref="NetworkSetting"/>; the core builds the whole change from the machine's file, <c>Device</c> being the Bridged field's text.</summary>
    public sealed record SetNetwork(string Mode, string Device = "", string? ShareAddress = null, string? Subnet = null) : MachineChange;
    public sealed record AddForward(Forward Forward) : MachineChange;
    public sealed record RemoveForward(string Name) : MachineChange;
    public sealed record AddShare(Share Share) : MachineChange;
    public sealed record RemoveShare(string Name) : MachineChange;
    public sealed record DetachDrive(string Name) : MachineChange;
    /// <summary>A null port returns to the machine's default line.</summary>
    public sealed record SetConsole(string? Port) : MachineChange;
    public sealed record SetHostGpu(bool On) : MachineChange;
    /// <summary>A CD-ROM image in a new drive at <c>Target</c>.</summary>
    public sealed record AttachCd(string Path, ScsiAddress Target) : MachineChange;
    /// <summary>A new, empty system disk.</summary>
    public sealed record CreateDisk(ulong SizeMib) : MachineChange;
}

/// <summary>What the settings sheet decides itself, matching the Linux app.</summary>
public static class MachineSettingsRules
{
    /// <summary>The person's lines from what an edit returned, each with the command to copy when it names one.</summary>
    public static List<(string Text, string? Copy)> Notes(IEnumerable<ReportLine> lines) =>
        lines.Where(l => l.Shown != null).Select(l => (l.Shown!, l.Copy)).ToList();

    /// <summary>Choosing the default line clears the choice, as the CLI's console-set without --port does.</summary>
    public static MachineChange SetConsoleTo(ConsoleLine l) => new MachineChange.SetConsole(l.IsDefault ? null : l.Name);

    /// <summary>Hardware settings are locked while the machine is up.</summary>
    public static bool Editable(MachineState s) => s is MachineState.Stopped or MachineState.Exited;

    public static bool CanAddForward(string name, int hostPort, int guestPort) =>
        name.Trim().Length > 0 && hostPort is >= 1 and <= 65535 && guestPort is >= 1 and <= 65535;

    public static bool CanAddShare(string name, string dir) => name.Trim().Length > 0 && dir.Trim().Length > 0;
}
