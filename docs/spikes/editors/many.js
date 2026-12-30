// Many sessions at once in one connection of `ssh2`, the library that the ssh extension of VSCodium uses.
// many.js NAME NUMBER, on the computer that hideCore runs on. Before: npm install ssh2
const { Client } = require("ssh2");
const { spawn } = require("child_process");
const { Duplex } = require("stream");
const fs = require("fs");
const os = require("os");

const [name, number] = [process.argv[2], Number(process.argv[3])];
const proxy = spawn("hidecore", ["ssh-proxy", name]);
const sock = Duplex.from({ readable: proxy.stdout, writable: proxy.stdin });
const client = new Client();
const refused = {};
let answered = 0;
let left = number;

function one() {
  if (--left > 0) return;
  console.log(`${name}: ${answered} of ${number} answered`, refused);
  process.exit();
}

client.on("ready", () => {
  for (let i = 0; i < number; i++) {
    client.exec("sleep 3; echo ok", (error, session) => {
      if (error) {
        refused[error.message] = (refused[error.message] || 0) + 1;
        return one();
      }
      session.on("data", () => answered++).on("close", one);
    });
  }
});
client.connect({
  sock,
  username: os.userInfo().username,
  privateKey: fs.readFileSync(`${os.homedir()}/.hidecore/ssh/id_ed25519`),
});
