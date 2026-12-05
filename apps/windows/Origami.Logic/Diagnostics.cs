namespace Origami.Logic;

/// <summary>What the Diagnostics window shows around the core's report: the machine's name and state.</summary>
public sealed record MachineDiag(string Name, MachineState State);

/// <summary>A machine's Diagnostics group as the core words it: the rows, and a long value to fold away, the command line.</summary>
public sealed record MachineReport(string Text, string? FoldTitle, string? FoldText);
