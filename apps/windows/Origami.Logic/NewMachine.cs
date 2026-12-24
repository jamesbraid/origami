namespace Origami.Logic;

/// <summary>One catalogue entry: a machine the core can create.</summary>
public sealed record Offering(string Id, string Engine, string Product, string Topology, int Nodes, int Cpus, bool RunsIrix = true, string Label = "", bool NeedsProm = false);

/// <summary>What the New Machine sheet shows, matching the Linux app.</summary>
public static class NewMachine
{
    public static string Label(Offering o) => o.Label;

    /// <summary>One entry per offering ID: two engines may list the same machine.</summary>
    public static IReadOnlyList<Offering> Models(IReadOnlyList<Offering> offerings) => offerings.DistinctBy(o => o.Id).ToList();

    /// <summary>The engines that offer <paramref name="id"/>, in catalogue order.</summary>
    public static IReadOnlyList<string> EnginesFor(IReadOnlyList<Offering> offerings, string id) =>
        offerings.Where(o => o.Id == id).Select(o => o.Engine).Distinct().ToList();

    /// <summary>Whether <paramref name="id"/> on <paramref name="engine"/> needs a boot PROM file the person has.</summary>
    public static bool NeedsProm(IReadOnlyList<Offering> offerings, string id, string engine) =>
        offerings.Any(o => o.Id == id && o.Engine == engine && o.NeedsProm);

    /// <summary>Create is offered once the name has something besides spaces and a PROM the model needs is picked; the core rejects the rest.</summary>
    public static bool CanCreate(string name, int selected, bool needsProm = false, string? prom = null) =>
        selected >= 0 && name.Trim().Length > 0 && (!needsProm || prom is not null);
}
