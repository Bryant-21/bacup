using System.Collections.Concurrent;
using Serilog;
using Serilog.Core;
using Serilog.Events;

internal sealed class ShaderReadErrors : ILogEventSink
{
    private static readonly ConcurrentQueue<string> Errors = new();

    internal static void Initialize() => CUE4Parse.CUE4ParseLog.UseLogger(
        new LoggerConfiguration().MinimumLevel.Error().WriteTo.Sink(new ShaderReadErrors()).CreateLogger());

    public void Emit(LogEvent error)
    {
        // CUE4Parse catches shader-map exceptions independently of FatalObjectSerializationErrors.
        if (error.Level >= LogEventLevel.Error && error.MessageTemplate.Text.Contains("inline shader maps"))
            Errors.Enqueue(error.Exception?.GetBaseException().Message ?? error.RenderMessage());
    }

    internal static void Clear() => Errors.Clear();

    internal static void ThrowIfAny()
    {
        if (!Errors.TryDequeue(out var error)) return;
        Errors.Clear();
        throw new InvalidDataException("Incomplete compiled material bindings: " + error);
    }
}
