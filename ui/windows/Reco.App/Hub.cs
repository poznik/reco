using System.Runtime.InteropServices.WindowsRuntime;
using System.Text.Json.Nodes;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml.Media.Imaging;

namespace Reco.App;

/// <summary>Общее для всех окон: состояние <c>reco.exe</c>, настройки, программы, перемены в папке встреч.</summary>
public static class Hub
{
    private static DispatcherQueue queue = null!;
    private static DispatcherQueueTimer timer = null!;
    private static DispatcherQueueTimer settle = null!;
    private static FileSystemWatcher? watcher;
    private static bool asking;
    private static int busyViews;
    private static readonly Dictionary<string, (string Name, string Path)> Known = new(StringComparer.OrdinalIgnoreCase);
    private static readonly Dictionary<(string Path, int Side), Task<WriteableBitmap?>> Icons = [];

    public static string Home { get; private set; } = "";

    /// <summary>Последний ответ на «state».</summary>
    public static JsonNode? State { get; private set; }

    public static JsonNode? Settings { get; private set; }

    /// <summary>Отвечает ли <c>reco.exe</c>.</summary>
    public static bool Alive { get; private set; } = true;

    public static JsonNode? Work => State?["work"];

    /// <summary>Встреча, которую сейчас обрабатывают.</summary>
    public static JsonNode? Now => Work?["now"];

    public static bool Processing => Settings is null || Settings.Is("process");

    public static bool WantsSummary => Settings?["summary"] is not null;

    /// <summary>Обновилось состояние записи и очереди.</summary>
    public static event Action? Ticked;

    /// <summary>Встречи на диске изменились.</summary>
    public static event Action? Moved;

    /// <summary>Изменились настройки или стали известны программы.</summary>
    public static event Action? Learned;

    public static void Open(string home)
    {
        Home = home;
        Api.Call("open", ("home", home));
        queue = DispatcherQueue.GetForCurrentThread();
        timer = queue.CreateTimer();
        timer.Tick += (_, _) => Safely("состояние", Tick);
        settle = queue.CreateTimer();
        settle.IsRepeating = false;
        settle.Interval = TimeSpan.FromMilliseconds(300);
        settle.Tick += (_, _) => Safely("папка встреч", () => Moved?.Invoke());
        Pace();
        timer.Start();
        Tick();
        _ = Learn();
    }

    public static void Stop()
    {
        timer.Stop();
        settle.Stop();
        watcher?.Dispose();
    }

    /// <summary>Идёт запись на экране: уровни нужны чаще.</summary>
    public static void Lively(bool on)
    {
        busyViews = Math.Max(0, busyViews + (on ? 1 : -1));
        Pace();
    }

    private static void Pace() => timer.Interval = TimeSpan.FromMilliseconds(busyViews > 0 && State.List("calls").Any() ? 150 : 1000);

    private static void Tick()
    {
        if (!asking)
        {
            _ = Refresh();
        }
    }

    public static async Task Refresh()
    {
        asking = true;
        try
        {
            State = await Api.Ask("state");
            if (!Alive || Settings is null)
            {
                Alive = true;
                Settings = await Api.Ask("settings");
                Learned?.Invoke();
            }
        }
        catch (RecoException)
        {
            (Alive, State) = (false, null);
        }
        finally
        {
            asking = false;
        }

        Pace();
        Safely("показ состояния", () => Ticked?.Invoke());
    }

    /// <summary>Меняет настройки. Ошибку показывает тот, кто просил.</summary>
    public static async Task Set(params (string Key, JsonNode? Value)[] values)
    {
        var all = new JsonObject();
        foreach (var (key, value) in values)
        {
            all[key] = value;
        }

        Settings = await Api.Ask("set", ("values", all));
        Learned?.Invoke();
    }

    public static async Task Reread()
    {
        Settings = await Api.Ask("settings");
        Watch();
        Learned?.Invoke();
        Moved?.Invoke();
    }

    private static async Task Learn()
    {
        Watch();
        try
        {
            foreach (var p in (await Api.Run("history")).Items())
            {
                Known[p.Str("exe")!] = (p.Str("name") ?? Plain(p.Str("exe")!), p.Str("path")!);
            }

            Learned?.Invoke();
        }
        catch (RecoException e)
        {
            Api.Log("history", new JsonObject { ["text"] = e.Message }, "error");
        }
    }

    private static void Watch()
    {
        watcher?.Dispose();
        watcher = null;
        var root = Api.Call("root")!.ToString();
        if (!Directory.Exists(root))
        {
            return;
        }

        watcher = new FileSystemWatcher(root) { IncludeSubdirectories = true, NotifyFilter = NotifyFilters.FileName | NotifyFilters.DirectoryName };
        void Later(object _, FileSystemEventArgs e) => queue.TryEnqueue(() => Safely("папка встреч", settle.Start));
        watcher.Created += Later;
        watcher.Deleted += Later;
        watcher.Renamed += Later;
        watcher.EnableRaisingEvents = true;
    }

    /// <summary>Имя программы для человека.</summary>
    public static string AppName(string? exe) => exe is null ? "Запись вручную" : Known.TryGetValue(exe, out var p) ? p.Name : Plain(exe);

    public static string? AppPath(string exe) => Known.TryGetValue(exe, out var p) ? p.Path : null;

    public static void Remember(string exe, string name, string path) => Known.TryAdd(exe, (name, path));

    private static string Plain(string exe) => Say.Cap(Path.GetFileNameWithoutExtension(exe));

    /// <summary>Значок программы, один на все строки, сторона в точках экрана. Пока его читают с диска, <paramref name="ready"/> придёт позже.</summary>
    public static async void Icon(string? path, int side, Action<WriteableBitmap> ready)
    {
        if (path is null)
        {
            return;
        }

        if (!Icons.TryGetValue((path, side), out var load))
        {
            Icons[(path, side)] = load = Load(path, side);
        }

        if (await load is { } icon)
        {
            ready(icon);
        }
    }

    private static async Task<WriteableBitmap?> Load(string path, int side)
    {
        try
        {
            var bytes = Convert.FromBase64String((await Api.Run("icon", ("path", path), ("size", side)))!.ToString());
            var icon = new WriteableBitmap(side, side);
            using var pixels = icon.PixelBuffer.AsStream();
            pixels.Write(bytes);
            return icon;
        }
        catch (Exception e) when (e is RecoException or FormatException)
        {
            // программу удалили, хватит и буквы
            Api.Log("window.icon", new JsonObject { ["path"] = path, ["side"] = side, ["text"] = e.Message }, "warn");
            return null;
        }
    }

    /// <summary>Исключение в тике таймера или деле очереди закрывает программу, поэтому оно идёт в журнал.</summary>
    public static void Safely(string what, Action deed)
    {
        try
        {
            deed();
        }
        catch (Exception e)
        {
            Fault(what, e);
        }
    }

    public static void Fault(string what, Exception e) =>
        Api.Log("failed", new JsonObject { ["what"] = what, ["kind"] = e.GetType().Name, ["text"] = e.Message, ["at"] = Place(e) }, "error");

    /// <summary>Строка нашего кода, где случилась ошибка: верхние строки обычно из WinUI.</summary>
    private static string? Place(Exception e)
    {
        var lines = (e.StackTrace ?? "").Split('\n').Select(l => l.Trim()).ToList();
        return lines.Find(l => l.Contains("Reco.App")) ?? lines.FirstOrDefault();
    }
}
