# Read-only probe of a Monogram Core V2 over its CDC serial port.
# Sends get_version, get_layout, get_check and get_state; programs nothing.
param([int]$ListenMs = 1500, [int]$WatchSeconds = 0)

$src = @'
using System;
using System.Collections.Generic;
using System.IO.Ports;
using System.Text;
using System.Threading;

public static class CoreProbe
{
    static int pos;
    static byte[] buf;

    static ulong ReadUInt(int n) { ulong v = 0; for (int i = 0; i < n; i++) v = (v << 8) | buf[pos++]; return v; }

    static string Str(int n) { string s = Encoding.UTF8.GetString(buf, pos, n); pos += n; return "\"" + s.Replace("\\", "\\\\").Replace("\"", "\\\"") + "\""; }

    static string Bin(int n) { StringBuilder sb = new StringBuilder("\"hex:"); for (int i = 0; i < n; i++) sb.Append(buf[pos++].ToString("x2")); return sb.Append("\"").ToString(); }

    static string Arr(int n) { StringBuilder sb = new StringBuilder("["); for (int i = 0; i < n; i++) { if (i > 0) sb.Append(","); sb.Append(Val()); } return sb.Append("]").ToString(); }

    static string Map(int n) { StringBuilder sb = new StringBuilder("{"); for (int i = 0; i < n; i++) { if (i > 0) sb.Append(","); string k = Val(); if (!k.StartsWith("\"")) k = "\"" + k + "\""; sb.Append(k).Append(":").Append(Val()); } return sb.Append("}").ToString(); }

    static string Val()
    {
        byte b = buf[pos++];
        if (b <= 0x7f) return b.ToString();
        if (b >= 0xe0) return ((sbyte)b).ToString();
        if (b >= 0xa0 && b <= 0xbf) return Str(b & 0x1f);
        if (b >= 0x90 && b <= 0x9f) return Arr(b & 0x0f);
        if (b >= 0x80 && b <= 0x8f) return Map(b & 0x0f);
        switch (b)
        {
            case 0xc0: return "null";
            case 0xc2: return "false";
            case 0xc3: return "true";
            case 0xc4: return Bin((int)ReadUInt(1));
            case 0xc5: return Bin((int)ReadUInt(2));
            case 0xc6: return Bin((int)ReadUInt(4));
            case 0xca: { byte[] f = new byte[4]; for (int i = 3; i >= 0; i--) f[i] = buf[pos++]; return BitConverter.ToSingle(f, 0).ToString(System.Globalization.CultureInfo.InvariantCulture); }
            case 0xcb: { byte[] f = new byte[8]; for (int i = 7; i >= 0; i--) f[i] = buf[pos++]; return BitConverter.ToDouble(f, 0).ToString(System.Globalization.CultureInfo.InvariantCulture); }
            case 0xcc: return ReadUInt(1).ToString();
            case 0xcd: return ReadUInt(2).ToString();
            case 0xce: return ReadUInt(4).ToString();
            case 0xcf: return ReadUInt(8).ToString();
            case 0xd0: return ((sbyte)ReadUInt(1)).ToString();
            case 0xd1: return ((short)ReadUInt(2)).ToString();
            case 0xd2: return ((int)ReadUInt(4)).ToString();
            case 0xd3: return ((long)ReadUInt(8)).ToString();
            case 0xd9: return Str((int)ReadUInt(1));
            case 0xda: return Str((int)ReadUInt(2));
            case 0xdb: return Str((int)ReadUInt(4));
            case 0xdc: return Arr((int)ReadUInt(2));
            case 0xdd: return Arr((int)ReadUInt(4));
            case 0xde: return Map((int)ReadUInt(2));
            case 0xdf: return Map((int)ReadUInt(4));
        }
        throw new Exception("unsupported msgpack byte 0x" + b.ToString("x2"));
    }

    public static string Decode(byte[] payload)
    {
        buf = payload; pos = 0;
        try { string s = Val(); if (pos != payload.Length) s += "  (+" + (payload.Length - pos) + " trailing bytes)"; return s; }
        catch (Exception e) { return "DECODE ERROR " + e.Message + " raw=" + BitConverter.ToString(payload); }
    }

    static byte[] Frame(byte[] payload)
    {
        List<byte> f = new List<byte>();
        f.Add(0x7e);
        foreach (byte b in payload) { if (b == 0x7d || b == 0x7e) { f.Add(0x7d); f.Add((byte)(b ^ 0x20)); } else f.Add(b); }
        f.Add(0x7e);
        return f.ToArray();
    }

    // {key: true} or {key: <small positive int>}
    static byte[] Msg(string key, int arg)
    {
        List<byte> m = new List<byte>();
        m.Add(0x81);
        byte[] k = Encoding.ASCII.GetBytes(key);
        m.Add((byte)(0xa0 | k.Length));
        m.AddRange(k);
        m.Add(arg < 0 ? (byte)0xc3 : (byte)arg);
        return m.ToArray();
    }

    static List<byte> cur = new List<byte>();
    static bool esc = false;

    static void Pump(SerialPort p, List<string> log, string tag)
    {
        while (p.BytesToRead > 0)
        {
            int b = p.ReadByte();
            if (b < 0) break;
            if (b == 0x7e) { if (cur.Count > 0) { log.Add(tag + " <- " + Decode(cur.ToArray())); cur.Clear(); } esc = false; }
            else if (b == 0x7d) esc = true;
            else { cur.Add(esc ? (byte)(b ^ 0x20) : (byte)b); esc = false; }
        }
    }

    static void Listen(SerialPort p, List<string> log, string tag, int ms)
    {
        DateTime end = DateTime.UtcNow.AddMilliseconds(ms);
        while (DateTime.UtcNow < end) { Pump(p, log, tag); Thread.Sleep(5); }
    }

    public static string[] Run(string portName, int listenMs, int watchSeconds, int[] stateIds)
    {
        List<string> log = new List<string>();
        using (SerialPort p = new SerialPort(portName, 300000, Parity.None, 8, StopBits.One))
        {
            p.DtrEnable = true; p.RtsEnable = true; p.ReadTimeout = 200; p.WriteTimeout = 1000;
            p.Open();
            log.Add("opened " + portName + " @300000");
            Listen(p, log, "idle", 300);
            string[] keys = new string[] { "get_version", "get_layout", "get_check" };
            foreach (string k in keys)
            {
                byte[] f = Frame(Msg(k, -1));
                p.Write(f, 0, f.Length);
                log.Add("-> {" + k + ": true}");
                Listen(p, log, k, listenMs);
            }
            foreach (int id in stateIds)
            {
                byte[] f = Frame(Msg("get_state", id));
                p.Write(f, 0, f.Length);
                log.Add("-> {get_state: " + id + "}");
                Listen(p, log, "state" + id, listenMs);
            }
            if (watchSeconds > 0)
            {
                log.Add("watching for input for " + watchSeconds + " s");
                DateTime end = DateTime.UtcNow.AddSeconds(watchSeconds);
                DateTime nextPing = DateTime.UtcNow.AddSeconds(2);
                while (DateTime.UtcNow < end)
                {
                    Pump(p, log, "watch");
                    if (DateTime.UtcNow > nextPing) { byte[] f = Frame(Msg("get_check", -1)); p.Write(f, 0, f.Length); nextPing = DateTime.UtcNow.AddSeconds(2); }
                    Thread.Sleep(2);
                }
            }
            p.Close();
        }
        return log.ToArray();
    }
}
'@
Add-Type -TypeDefinition $src -Language CSharp

$dev = Get-CimInstance Win32_PnPEntity | Where-Object { $_.DeviceID -match 'VID_0483&PID_A2C5&MI_00' -and $_.Name -match '\((COM\d+)\)' } | Select-Object -First 1
if (-not $dev) { 'Monogram Core serial port not found'; exit 1 }
$null = $dev.Name -match '\((COM\d+)\)'
$port = $Matches[1]
"Core serial port: $port"
[CoreProbe]::Run($port, $ListenMs, $WatchSeconds, @(0, 1)) | ForEach-Object { $_ }
