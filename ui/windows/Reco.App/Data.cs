using System.Globalization;
using System.Text.Json.Nodes;

namespace Reco.App;

public enum Look { Ready, Recording, Working, Waiting, Later, Broken }

/// <summary>Встреча в списке.</summary>
public sealed class Card
{
    public required string Id { get; init; }
    public DateTime Start { get; init; }
    public int Seconds { get; init; }
    private string? Known { get; init; }

    /// <summary>Программа. У идущей записи её знает только трей.</summary>
    public string? App => Known ?? (Recording ? Status.Call(Id).Str("app") : null);

    public string? Title { get; init; }
    public List<string> People { get; init; } = [];
    /// <summary>Кто назван среди собеседников: по их репликам можно искать.</summary>
    public List<string> Speakers { get; init; } = [];
    public bool InCalendar { get; init; }
    public bool Text { get; init; }
    public bool Summary { get; init; }
    public bool Sound { get; init; }
    public bool Recording { get; init; }
    public string? Again { get; init; }
    public bool Imported { get; init; }
    public JsonNode? Trouble { get; init; }

    public string Topic => Title ?? "Без темы";
    public DateTime End => Start.AddSeconds(Seconds);
    public int Minutes => Math.Max(1, (int)Math.Round(Seconds / 60.0));

    public static Card Read(JsonNode m) => new()
    {
        Id = m.Str("id") ?? "",
        Start = DateTimeOffset.TryParse(m.Str("started"), CultureInfo.InvariantCulture, out var at) ? at.LocalDateTime
            : DateTime.TryParse(m.Str("started"), CultureInfo.InvariantCulture, out var plain) ? plain : DateTime.MinValue,
        Seconds = (int)m.Num("seconds"),
        Known = m.Str("app"),
        Title = m.Str("title"),
        People = [.. m.List("people").Select(p => p.ToString())],
        Speakers = [.. m.List("speakers").Where(p => p is JsonValue).Select(p => p.ToString())],
        InCalendar = m.Is("in_calendar"),
        Text = m.Is("text"),
        Summary = m.Is("summary"),
        Sound = m.List("audio").Any(a => a.GetValue<bool>()),
        Recording = m.Is("recording"),
        Again = m.Str("again"),
        Imported = m.Has("imported"),
        // копия: у части ответа есть ссылка на целое, и список на тысячи встреч остался бы в памяти
        Trouble = m["trouble"]?.DeepClone(),
    };

    /// <summary>Что со встречей сейчас.</summary>
    public Look Look
    {
        get
        {
            if (Recording) return Look.Recording;
            // голоса в готовой встрече узнаются незаметно
            if (Hub.Now.Str("folder") == Id && Hub.Now.Str("what") != "voices") return Look.Working;
            if (Trouble is not null) return Trouble.Str("kind") == "empty" ? Look.Ready : Trouble.Has("next") ? Look.Later : Look.Broken;
            if (Again is not null || (!Text && Sound && !Imported && Hub.Processing)) return Look.Waiting;
            return !Summary && Text && !Imported && Hub.WantsSummary ? Look.Waiting : Look.Ready;
        }
    }
}

public sealed record Line(int Index, double Start, double End, string Who, string Text);

/// <param name="Auto">Имя поставил Reco по голосу.</param>
/// <param name="Like">На кого похож голос, о котором Reco спрашивает.</param>
public sealed record Voice(string Id, string? Name, string Label, bool Auto, string? Like);

/// <summary>Встреча целиком.</summary>
public sealed class Meeting
{
    public required Card Card { get; init; }
    public List<Line> Lines { get; init; } = [];
    public List<Voice> Voices { get; init; } = [];
    public JsonArray Sections { get; init; } = [];
    public string Me { get; init; } = "Я";
    public bool Split { get; init; }
    public bool CallSilent { get; init; }
    public JsonNode? Other { get; init; }
    public string? Link { get; init; }

    public static Meeting Read(JsonNode m) => new()
    {
        Card = Card.Read(m),
        Lines = [.. m.List("lines").Select((l, i) => new Line(i, l.Num("start") / 1000, l.Num("end") / 1000, l.Str("who") ?? "them", l.Str("text") ?? ""))],
        Voices = [.. m.List("speakers").Select(v => new Voice(v.Str("id") ?? "them", v.Str("name"), v.Str("label") ?? "Собеседник", v.Is("auto"), v.Str("like")))],
        Sections = m["sections"]?.DeepClone() as JsonArray ?? [],
        Me = m.Str("me") ?? "Я",
        Split = m.Is("split"),
        CallSilent = m.Is("call_silent"),
        Other = m["other"]?.DeepClone(),
        Link = m.Str("link"),
    };

    private Dictionary<string, List<string>>? same;

    /// <summary>Голоса того же человека, самый говорящий первым. Голос без имени — сам по себе.</summary>
    public List<string> Same(string who) => (same ??= Group()).GetValueOrDefault(who) ?? [who];

    /// <summary>Голос, по которому человека видно в окне: его цвет и строка.</summary>
    public string Lead(string who) => Same(who)[0];

    private Dictionary<string, List<string>> Group()
    {
        var talk = Lines.GroupBy(l => l.Who).ToDictionary(g => g.Key, g => g.Sum(l => l.End - l.Start));
        var people = Voices.GroupBy(v => v.Name is { } name ? $"имя {name}" : $"голос {v.Id}").Select(g => g.Select(v => v.Id).OrderByDescending(id => talk.GetValueOrDefault(id)).ToList());
        return people.SelectMany(p => p.Select(id => (id, p))).ToDictionary(x => x.id, x => x.p);
    }

    public string Name(string who) => who == "me" ? Me : Voices.Find(v => v.Id == who)?.Label ?? "Собеседник";

    public double Length => Math.Max(1, Math.Max(Card.Seconds, Lines.Count > 0 ? Lines[^1].End : 0));
}

/// <summary>Числа, даты и имена словами.</summary>
public static class Say
{
    private static readonly CultureInfo Russian = CultureInfo.GetCultureInfo("ru-RU");

    public static string Count(int n, string one, string few, string many)
    {
        var (d, h) = (n % 10, n % 100);
        return $"{n} {(d == 1 && h != 11 ? one : d is >= 2 and <= 4 && h is < 12 or > 14 ? few : many)}";
    }

    public static string Clock(double seconds)
    {
        var s = Math.Max(0, (int)seconds);
        return s >= 3600 ? $"{s / 3600}:{s / 60 % 60:00}:{s % 60:00}" : $"{s / 60}:{s % 60:00}";
    }

    public static string Length(int minutes) =>
        minutes < 60 ? $"{minutes} мин" : $"{minutes / 60} ч{(minutes % 60 > 0 ? $" {minutes % 60} мин" : "")}";

    public static string DayMonth(DateTime d) => d.ToString("d MMMM", Russian) + (d.Year == DateTime.Now.Year ? "" : d.ToString(" yyyy", Russian));

    public static string Day(DateTime d) => (DateTime.Today - d.Date).Days switch
    {
        0 => "Сегодня",
        1 => "Вчера",
        _ => Cap(d.ToString("dddd", Russian)),
    };

    public static string DayTitle(DateTime d) => (DateTime.Today - d.Date).Days is 0 or 1
        ? $"{Day(d)}, {d.ToString("dddd", Russian)} {DayMonth(d)}" : $"{Day(d)}, {DayMonth(d)}";

    public static string Cap(string s) => s.Length == 0 ? s : char.ToUpper(s[0], Russian) + s[1..];

    public static string Size(double bytes) => bytes >= 1e9 ? $"{(bytes / 1e9).ToString("0.0", Russian)} ГБ" : $"{Math.Ceiling(bytes / 1e6):0} МБ";

    public static string People(List<string> people, int max = 3)
    {
        if (people.Count == 0) return "Участники неизвестны";
        var short_ = people.Select(Surname).ToList();
        return short_.Count <= max ? string.Join(", ", short_) : $"{string.Join(", ", short_.Take(max - 1))} и ещё {short_.Count - max + 1}";
    }

    /// <summary>«Анна Полевая» и «Полевая Анна Петровна» в списке — по второму слову и по первому.</summary>
    private static string Surname(string name)
    {
        var parts = name.Split(' ', StringSplitOptions.RemoveEmptyEntries);
        return parts.Length == 2 ? parts[1] : parts.Length > 2 ? parts[0] : name;
    }

    /// <summary>Как в поиске ядра: регистр и «ё» не важны. Длина строки не меняется.</summary>
    public static string Fold(string s) => s.ToLowerInvariant().Replace('ё', 'е');

    /// <summary>Буквы латиницей: программы созвонов пишут одних и тех же людей то так, то так.</summary>
    private static string Latin(string s) => string.Concat(Fold(s).Select(c => c is >= 'а' and <= 'я' ? Letters[c - 'а'] : c.ToString()));

    private static readonly string[] Letters =
        ["a", "b", "v", "g", "d", "e", "zh", "z", "i", "y", "k", "l", "m", "n", "o", "p", "r", "s", "t", "u", "f", "kh", "ts", "ch", "sh", "shch", "", "y", "", "e", "yu", "ya"];

    /// <summary>Имена, где любое слово начинается с набранного, русскими или латинскими буквами. Порядок слов не важен.</summary>
    public static List<string> Like(string typed, IEnumerable<string> names)
    {
        static string[] Words(string s) => Latin(s).Split([' ', ',', '.'], StringSplitOptions.RemoveEmptyEntries);
        var parts = Words(typed);
        return parts.Length == 0 ? [] : [.. names.Where(n => Words(n) is var own && parts.All(p => own.Any(w => w.StartsWith(p, StringComparison.Ordinal))))];
    }

    /// <summary>Отрывок вокруг найденного.</summary>
    public static string Around(string text, string query, int around = 46)
    {
        var at = Fold(text).IndexOf(Fold(query.Trim()), StringComparison.Ordinal);
        if (at < 0) return text;
        var (a, b) = (Math.Max(0, at - around), Math.Min(text.Length, at + query.Length + around));
        if (a > 0 && text.IndexOf(' ', a) is var space && space >= 0 && space < at) a = space + 1;
        return (a > 0 ? "…" : "") + text[a..b] + (b < text.Length ? "…" : "");
    }

    public static string At(double unix)
    {
        var at = DateTimeOffset.FromUnixTimeSeconds((long)unix).LocalDateTime;
        return at.Date == DateTime.Today ? at.ToString("HH:mm") : $"{DayMonth(at)}, {at:HH:mm}";
    }
}
