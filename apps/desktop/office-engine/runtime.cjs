// SPDX-License-Identifier: GPL-3.0-or-later
// The module imports only our drawing operations, entropy and monotonic time.
// Do not pass a Node WASI instance, environment or file descriptors to the worker.
module.exports = function instantiate(bytes, office, canvas) {
  let memory
  const data = () => new DataView(memory.buffer)
  const wasi = {
    environ_sizes_get(count, size) {
      data().setUint32(count, 0, true)
      data().setUint32(size, 0, true)
      return 0
    },
    environ_get: () => 0,
    random_get(ptr, size) {
      crypto.getRandomValues(new Uint8Array(memory.buffer, ptr, size))
      return 0
    },
    clock_time_get(clock, precision, ptr) {
      data().setBigUint64(ptr, BigInt(Math.floor(performance.now() * 1e6)), true)
      return 0
    },
    fd_write: () => 8,
    proc_exit() {
      throw Error('Office renderer stopped')
    },
  }
  const mod = new WebAssembly.Module(bytes)
  const { exports } = new WebAssembly.Instance(mod, {
    office,
    canvas,
    wasi_snapshot_preview1: wasi,
  })
  memory = exports.memory
  return exports
}
