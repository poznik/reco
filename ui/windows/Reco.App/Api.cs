using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json.Nodes;

namespace Reco.App;

/// <summary>Ошибка с текстом для человека.</summary>
public sealed class RecoException(string text) : Exception(text);

/// <summary>Библиотека на Rust и канал к <c>reco.exe</c>. Устройство: docs/06-UI.md.</summary>
public static unsafe partial class Api
{
    [LibraryImport("reco_ffi", EntryPoint = "reco_call")]
    private static partial byte* Raw(byte* text, nuint length, nuint* answer);

    [LibraryImport("reco_ffi", EntryPoint = "reco_free")]
    private static partial void Free(byte* at, nuint length);

    /// <summary>Просьба к библиотеке в этом же потоке.</summary>
    public static JsonNode? Call(string what, params (string Key, JsonNode? Value)[] args) => Send(Pack(what, args));

    /// <summary>То же в стороне от потока окна: чтение файлов, поиск, канал.</summary>
    public static Task<JsonNode?> Run(string what, params (string Key, JsonNode? Value)[] args)
    {
        var question = Pack(what, args);
        return Task.Run(() => Send(question));
    }

    /// <summary>Просьба к <c>reco.exe</c>: только он меняет файлы.</summary>
    public static Task<JsonNode?> Ask(string what, params (string Key, JsonNode? Value)[] args) =>
        Run("ask", ("text", Pack(what, args)));

    public static void Log(string name, JsonObject? data = null, string level = "info")
    {
        try
        {
            Call("log", ("event", name), ("level", level), ("data", data ?? []));
        }
        catch (Exception)
        {
            // журнал не должен мешать работе
        }
    }

    private static JsonObject Pack(string what, (string Key, JsonNode? Value)[] args)
    {
        var question = new JsonObject { ["do"] = what };
        foreach (var (key, value) in args)
        {
            question[key] = value;
        }

        return question;
    }

    private static JsonNode? Send(JsonObject question)
    {
        var text = Encoding.UTF8.GetBytes(question.ToJsonString());
        JsonNode? answer;
        nuint length = 0;
        fixed (byte* at = text)
        {
            var raw = Raw(at, (nuint)text.Length, &length);
            try
            {
                answer = JsonNode.Parse(new ReadOnlySpan<byte>(raw, (int)length));
            }
            finally
            {
                Free(raw, length);
            }
        }

        return answer?["error"] is { } error ? throw new RecoException(error.ToString()) : answer?["ok"];
    }
}

/// <summary>Короткое чтение полей JSON: чего нет, то пустое.</summary>
public static class Json
{
    public static string? Str(this JsonNode? node, string key) => node?[key] is JsonValue v && v.TryGetValue<string>(out var s) && s.Length > 0 ? s : null;

    public static bool Is(this JsonNode? node, string key) => node?[key] is JsonValue v && v.TryGetValue<bool>(out var b) && b;

    public static double Num(this JsonNode? node, string key) => node?[key] is JsonValue v ? Of(v) : 0;

    public static double Of(JsonNode? node) =>
        node is JsonValue v ? v.TryGetValue<double>(out var d) ? d : v.TryGetValue<long>(out var n) ? n : 0 : 0;

    public static bool Has(this JsonNode? node, string key) => node?[key] is not null;

    public static IEnumerable<JsonNode> List(this JsonNode? node, string key) => node?[key].Items() ?? [];

    public static IEnumerable<JsonNode> Items(this JsonNode? node) => node is JsonArray list ? list.OfType<JsonNode>() : [];
}
