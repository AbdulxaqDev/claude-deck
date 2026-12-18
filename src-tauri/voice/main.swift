// "Claude Deck Voice": turns speech into text with Apple's on-device engine.
//
// Why a separate program: macOS gives a permission to an app *and everything it
// starts*. If Claude Deck itself had the microphone, every command Claude runs in a
// chat would have it too. This helper disclaims Claude Deck, so it asks for the
// microphone under its own name, and it only works when Claude Deck started it.
//
// Audio stays in memory: nothing is written to disk and there is no network code.
// The only download is Apple's language file, and only after `install`.
//
// Usage: helper listen | install
//   stdin:  "stop" = finish and return the text; "cancel" or end of input = quit.
//   stdout: one JSON object per line.
import AVFoundation
import CryptoKit
import Darwin
import Foundation
import Security
import Speech

let maxSeconds = 600.0
let silenceSeconds = 60.0

// MARK: output

let outLock = NSLock()
func emit(_ o: [String: Any]) {
  guard var d = try? JSONSerialization.data(withJSONObject: o) else { return }
  d.append(10)
  outLock.lock()
  defer { outLock.unlock() }
  d.withUnsafeBytes { p in
    var off = 0
    while off < p.count {
      let n = write(1, p.baseAddress! + off, p.count - off)
      if n < 0 && errno == EINTR { continue }
      if n <= 0 { _exit(0) }  // Claude Deck is gone
      off += n
    }
  }
}

func fail(_ code: String) -> Never {
  emit(["type": "error", "code": code])
  exit(1)
}

// MARK: who may use this

func path(of pid: pid_t) -> String? {
  var buf = [CChar](repeating: 0, count: 4096)
  guard proc_pidpath(pid, &buf, UInt32(buf.count)) > 0 else { return nil }
  return String(cString: buf)
}

/// Kernel facts about a process (`struct proc_uniqidentifierinfo`). `version` changes
/// with every exec; `parentVersion` is the parent's at the moment it started this one.
struct ProcID {
  var uuid: (UInt64, UInt64) = (0, 0)
  var unique: UInt64 = 0
  var parentUnique: UInt64 = 0
  var version: Int32 = 0
  var parentVersion: Int32 = 0
  var reserved: (UInt64, UInt64) = (0, 0)

  static func of(_ pid: pid_t) -> ProcID? {
    var v = ProcID()
    let size = Int32(MemoryLayout<ProcID>.size)
    return proc_pidinfo(pid, 17, 1, &v, size) == size ? v : nil
  }
}

func pipe(_ pid: pid_t, _ fd: Int32) -> pipe_info? {
  var v = pipe_fdinfo()
  let size = Int32(MemoryLayout<pipe_fdinfo>.size)
  return proc_pidfdinfo(pid, fd, PROC_PIDFDPIPEINFO, &v, size) == size ? v.pipeinfo : nil
}

/// Does `pid` hold the other end of my pipe `fd`?
func holdsOtherEnd(_ pid: pid_t, of fd: Int32) -> Bool {
  guard let mine = pipe(getpid(), fd), mine.pipe_peerhandle != 0 else { return false }
  var fds = [proc_fdinfo](repeating: proc_fdinfo(), count: 4096)
  let bytes = proc_pidinfo(pid, PROC_PIDLISTFDS, 0, &fds, Int32(fds.count * MemoryLayout<proc_fdinfo>.stride))
  guard bytes > 0 else { return false }
  return fds.prefix(Int(bytes) / MemoryLayout<proc_fdinfo>.stride).contains {
    $0.proc_fdtype == UInt32(PROX_FDTYPE_PIPE) && pipe(pid, $0.proc_fd)?.pipe_handle == mine.pipe_peerhandle
  }
}

func signature(_ code: SecCode) -> (cert: Data?, flags: UInt32)? {
  var file: SecStaticCode?
  var info: CFDictionary?
  guard SecCodeCopyStaticCode(code, [], &file) == errSecSuccess, let file,
    SecCodeCopySigningInformation(file, SecCSFlags(rawValue: kSecCSSigningInformation), &info) == errSecSuccess,
    let d = info as? [String: Any]
  else { return nil }
  let cert = (d[kSecCodeInfoCertificates as String] as? [SecCertificate])?.first
  return (cert.map { SecCertificateCopyData($0) as Data }, (d[kSecCodeInfoFlags as String] as? NSNumber)?.uint32Value ?? 0)
}

/// Is `pid` really Claude Deck: its identifier, signed with the same certificate as this
/// helper, and hardened (so nobody can load code into it)?
func isDeck(_ pid: pid_t) -> Bool {
  var me: SecCode?
  var other: SecCode?
  guard SecCodeCopySelf([], &me) == errSecSuccess, let me, let mine = signature(me),
    SecCodeCopyGuestWithAttributes(nil, [kSecGuestAttributePid: pid] as CFDictionary, [], &other) == errSecSuccess,
    let other, let theirs = signature(other), theirs.flags & 0x10000 != 0
  else { return false }
  var rule = "(identifier \"io.github.claudedeck\" or identifier \"io.github.claudedeck.dev\")"
  if let cert = mine.cert {
    rule += " and certificate leaf = H\"\(Insecure.SHA1.hash(data: cert).map { String(format: "%02x", $0) }.joined())\""
  }
  // Without a certificate (a build from source) only the identifier can be checked. macOS
  // then ties the microphone permission to that exact build.
  var req: SecRequirement?
  return SecRequirementCreateWithString(rule as CFString, [], &req) == errSecSuccess
    && SecCodeCheckValidity(other, [], req) == errSecSuccess
}

/// Only Claude Deck itself may use this helper, not a command in one of its chats.
/// Checking the parent's name is not enough: a program can start the helper and then
/// turn itself into Claude Deck. So the parent must also be unchanged since it started
/// the helper, and must be the one who reads its output.
func startedByDeck() -> Bool {
  let parent = getppid()
  guard let me = ProcID.of(getpid()), let before = ProcID.of(parent),
    before.version == me.parentVersion, isDeck(parent),
    holdsOtherEnd(parent, of: 0), holdsOtherEnd(parent, of: 1),
    let after = ProcID.of(parent)
  else { return false }
  return getppid() == parent && after.version == before.version
}

/// Replace this process with itself, no longer under Claude Deck's permissions.
func disclaimDeck() {
  let flag = "CLAUDE_DECK_VOICE_OWN"
  if getenv(flag) != nil {
    unsetenv(flag)
    return
  }
  typealias Fn = @convention(c) (UnsafeMutablePointer<posix_spawnattr_t?>, Int32) -> Int32
  guard let sym = dlsym(UnsafeMutableRawPointer(bitPattern: -2), "responsibility_spawnattrs_setdisclaim"),
    let me = path(of: getpid())
  else { fail("unsupported") }
  var attr: posix_spawnattr_t?
  posix_spawnattr_init(&attr)
  posix_spawnattr_setflags(&attr, Int16(POSIX_SPAWN_SETEXEC))
  guard unsafeBitCast(sym, to: Fn.self)(&attr, 1) == 0 else { fail("unsupported") }
  setenv(flag, "1", 1)
  var argv: [UnsafeMutablePointer<CChar>?] = CommandLine.arguments.map { strdup($0) }
  argv.append(nil)
  var pid: pid_t = 0
  posix_spawn(&pid, me, nil, &attr, argv, environ)
  fail("unsupported")  // only reached when it could not be replaced
}

// MARK: microphone

final class Mic: @unchecked Sendable {
  private let engine = AVAudioEngine()
  private let target: AVAudioFormat
  private let sink: (AVAudioPCMBuffer) -> Void
  private var lastLevel = 0.0
  private var started = Date()
  private var heard = false
  private var warned = false

  init(target: AVAudioFormat, sink: @escaping (AVAudioPCMBuffer) -> Void) {
    self.target = target
    self.sink = sink
    // Another microphone was plugged in or chosen: continue with that one.
    NotificationCenter.default.addObserver(forName: .AVAudioEngineConfigurationChange, object: engine, queue: .main) { [weak self] _ in
      guard let self else { return }
      self.engine.inputNode.removeTap(onBus: 0)
      do { try self.start() } catch { fail("microphone") }
    }
  }

  func start() throws {
    let input = engine.inputNode
    let format = input.outputFormat(forBus: 0)
    guard format.sampleRate > 0, format.channelCount > 0, let conv = AVAudioConverter(from: format, to: target) else {
      throw NSError(domain: "mic", code: 1)
    }
    conv.primeMethod = .none
    input.installTap(onBus: 0, bufferSize: 1024, format: format) { [weak self] buf, _ in self?.take(buf, conv) }
    engine.prepare()
    try engine.start()
  }

  func stop() {
    engine.inputNode.removeTap(onBus: 0)
    engine.stop()
  }

  private func take(_ buf: AVAudioPCMBuffer, _ conv: AVAudioConverter) {
    level(buf)
    let cap = AVAudioFrameCount(Double(buf.frameLength) * target.sampleRate / buf.format.sampleRate) + 32
    guard let out = AVAudioPCMBuffer(pcmFormat: target, frameCapacity: cap) else { return }
    var used = false
    let status = conv.convert(to: out, error: nil) { _, s in
      if used {
        s.pointee = .noDataNow
        return nil
      }
      used = true
      s.pointee = .haveData
      return buf
    }
    if status != .error, out.frameLength > 0 { sink(out) }
  }

  /// Loudness 0…1 for the animation, at most 30 times a second.
  private func level(_ buf: AVAudioPCMBuffer) {
    guard let ch = buf.floatChannelData, buf.frameLength > 0 else { return }
    var sum: Float = 0
    let n = Int(buf.frameLength)
    for i in 0..<n {
      let v = ch[0][i * buf.stride]
      sum += v * v
    }
    let db = 20 * log10(Double(max((sum / Float(n)).squareRoot(), 1e-7)))
    if db > -75 { heard = true }
    if !heard, !warned, Date().timeIntervalSince(started) > 4 {
      warned = true
      emit(["type": "quiet"])
    }
    let now = ProcessInfo.processInfo.systemUptime
    if now - lastLevel < 1.0 / 30 { return }
    lastLevel = now
    let v = min(max((db + 55) / 43, 0), 1)
    emit(["type": "level", "v": (v * 100).rounded() / 100])
  }
}

// MARK: speech

final class Session: @unchecked Sendable {
  private let lock = NSLock()
  private var reason: String?
  private var lastWords = Date()

  func stop(_ why: String) {
    lock.lock()
    defer { lock.unlock() }
    if reason == nil { reason = why }
  }
  var stopReason: String? {
    lock.lock()
    defer { lock.unlock() }
    return reason
  }
  func words() {
    lock.lock()
    defer { lock.unlock() }
    lastWords = Date()
  }
  var silent: Double {
    lock.lock()
    defer { lock.unlock() }
    return Date().timeIntervalSince(lastWords)
  }
}

func makeTranscriber() async -> SpeechTranscriber {
  guard SpeechTranscriber.isAvailable,
    let locale = await SpeechTranscriber.supportedLocale(equivalentTo: Locale(identifier: "en-US"))
  else { fail("unsupported") }
  return SpeechTranscriber(locale: locale, transcriptionOptions: [], reportingOptions: [.volatileResults], attributeOptions: [])
}

/// Emits the text as it grows; returns the final text.
func follow(_ t: SpeechTranscriber, _ session: Session) async throws -> String {
  var done = ""
  for try await r in t.results {
    let s = String(r.text.characters)
    if !s.trimmingCharacters(in: .whitespaces).isEmpty { session.words() }
    if r.isFinal {
      done += s
      emit(["type": "text", "final": done, "partial": ""])
    } else {
      emit(["type": "text", "final": done, "partial": s])
    }
  }
  return done
}

func install() async {
  let t = await makeTranscriber()
  do {
    if let req = try await AssetInventory.assetInstallationRequest(supporting: [t]) {
      let progress = req.progress
      let ticker = Task {
        while !Task.isCancelled {
          emit(["type": "download", "v": progress.fractionCompleted])
          try? await Task.sleep(for: .milliseconds(300))
        }
      }
      try await req.downloadAndInstall()
      ticker.cancel()
    }
    emit(["type": "installed"])
  } catch { fail("download") }
}

func listen(_ session: Session) async {
  let t = await makeTranscriber()
  guard let missing = try? await AssetInventory.assetInstallationRequest(supporting: [t]) else {
    // nil = everything is installed
    return await record(t, session)
  }
  _ = missing
  fail("needs_download")
}

func record(_ t: SpeechTranscriber, _ session: Session) async {
  switch AVCaptureDevice.authorizationStatus(for: .audio) {
  case .authorized: break
  case .notDetermined:
    emit(["type": "asking"])
    if await !AVCaptureDevice.requestAccess(for: .audio) { fail("denied") }
  default: fail("denied")
  }
  let analyzer = SpeechAnalyzer(modules: [t])
  guard let format = await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: [t]) else { fail("unsupported") }
  let (stream, feed) = AsyncStream<AnalyzerInput>.makeStream()
  let mic = Mic(target: format) { feed.yield(AnalyzerInput(buffer: $0)) }
  do { try mic.start() } catch { fail("microphone") }
  let begun = Date()
  session.words()
  emit(["type": "ready"])
  do {
    let text = Task { try await follow(t, session) }
    try await analyzer.start(inputSequence: stream)
    while session.stopReason == nil {
      try await Task.sleep(for: .milliseconds(50))
      if session.silent > silenceSeconds { session.stop("silence") }
      if Date().timeIntervalSince(begun) > maxSeconds { session.stop("limit") }
    }
    mic.stop()
    feed.finish()
    try await analyzer.finalizeAndFinishThroughEndOfInput()
    emit(["type": "done", "text": try await text.value, "reason": session.stopReason ?? "stop"])
  } catch { fail("speech") }
}

#if VOICE_TEST
  /// Test builds only: transcribe a sound file instead of the microphone.
  func transcribe(_ file: String) async {
    let t = await makeTranscriber()
    do {
      let text = Task { try await follow(t, Session()) }
      let a = SpeechAnalyzer(modules: [t])
      if let end = try await a.analyzeSequence(from: AVAudioFile(forReading: URL(fileURLWithPath: file))) {
        try await a.finalizeAndFinish(through: end)
      }
      emit(["type": "done", "text": try await text.value, "reason": "stop"])
    } catch { fail("speech") }
  }
#endif

// MARK: main

signal(SIGPIPE, SIG_IGN)
let args = Array(CommandLine.arguments.dropFirst())
#if VOICE_TEST
  if args.first == "status" {
    disclaimDeck()
    emit(["type": "status", "microphone": AVCaptureDevice.authorizationStatus(for: .audio).rawValue])
    exit(0)
  }
  if args.count == 2, args[0] == "file" {
    await transcribe(args[1])
    exit(0)
  }
#endif
guard startedByDeck() else { fail("not_allowed") }
disclaimDeck()

let session = Session()
Thread.detachNewThread {
  while let line = readLine() {
    if line == "stop" { session.stop("stop") }
    if line == "cancel" { _exit(0) }
  }
  _exit(0)  // Claude Deck closed or crashed: never keep listening
}
switch args.first {
case "listen": await listen(session)
case "install": await install()
default: fail("usage")
}
exit(0)
