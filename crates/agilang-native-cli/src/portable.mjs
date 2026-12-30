// AGILANG portable runtime. The compiler embeds this module with checked HIR.
export function run(write = line => console.log(line), limit = 1000000) {
  if (!Number.isSafeInteger(limit) || limit < 1) throw Error("Invalid instruction limit");
  const functions = new Map(program.functions.map(f => [f.name, f]));
  const tick = () => { if (--limit < 0) throw Error("AGILANG instruction limit"); };
  const copy = x => Array.isArray(x) ? x.map(copy) :
    x instanceof Map ? new Map([...x].map(([k,v]) => [k,copy(v)])) : x;
  function cast(x, t) {
    if (t === "F64") return Number(x);
    if (t === "F32") return Math.fround(Number(x));
    if (["I32","I64","U32","U64"].includes(t)) {
      const n = BigInt(typeof x === "number" ? Math.trunc(x) : x);
      const bits = Number(t.slice(1));
      return t[0] === "U" ? BigInt.asUintN(bits,n) : BigInt.asIntN(bits,n);
    }
    return x;
  }
  function binary(op, a, b) {
    if (typeof a !== typeof b && [typeof a,typeof b].every(t => ["bigint","number"].includes(t))) {
      a = Number(a); b = Number(b);
    }
    switch (op) {
      case "Add": return a+b;
      case "Subtract": return a-b;
      case "Multiply": return a*b;
      case "Divide": return a/b;
      case "Remainder": return a%b;
      case "Equal": return a===b;
      case "NotEqual": return a!==b;
      case "Less": return a<b;
      case "LessEqual": return a<=b;
      case "Greater": return a>b;
      case "GreaterEqual": return a>=b;
      case "BitAnd": return a&b;
      case "BitOr": return a|b;
      case "BitXor": return a^b;
      case "ShiftLeft": case "ShiftRight":
        if (b<0n || b>=64n) throw Error("Invalid shift");
        return op==="ShiftLeft" ? a<<b : a>>b;
      default: throw Error("Unsupported operator " + op);
    }
  }
  function invoke(name, args, depth) {
    if (depth > 128) throw Error("AGILANG call depth");
    const fn = functions.get(name);
    if (!fn) {
      switch (name) {
        case "print": write(args.map(String).join(" ")); return;
        case "to_string": return String(args[0]);
        case "len": return BigInt(args[0].length);
        case "sqrt": return Math.sqrt(Number(args[0]));
        case "append": args[0].push(Number(args[1])); return;
        case "list_new": {
          const size = Number(args[0]);
          if (size < 0 || size > 1000000) throw Error("Invalid array size");
          return Array(size).fill(Number(args[1]));
        }
        default: throw Error("Unsupported function " + name);
      }
    }
    const scopes = [new Map(fn.params.map((p,i) => [p.name,copy(cast(args[i],p.ty))]))];
    function binding(key) {
      for (let i=scopes.length-1; i>=0; --i) if (scopes[i].has(key)) return scopes[i];
      throw Error("Unknown variable " + key);
    }
    function slot(x) {
      const xs = expr(x.object), i = Number(expr(x.index));
      if (!Number.isInteger(i) || i<0 || i>=xs.length) throw Error("Index out of range");
      return [xs,i];
    }
    function expr(node) {
      tick();
      const [kind,x] = Object.entries(node)[0];
      switch (kind) {
        case "Integer": return cast(BigInt(x[0]),x[1]);
        case "Float": return cast(x[0],x[1]);
        case "String": case "Bool": return x[0];
        case "Identifier": return binding(x[0]).get(x[0]);
        case "ListLiteral": return x[0].map(v => cast(expr(v),x[1].List));
        case "ObjectLiteral": return new Map(x[0].map(([key,v]) => [key,copy(expr(v))]));
        case "MemberAccess": return expr(x.object).get(x.member);
        case "Index": { const [xs,i] = slot(x); return xs[i]; }
        case "Call": return cast(invoke(x.callee.Identifier[0],x.args.map(expr),depth+1),x.ty);
        case "Binary": {
          const left = expr(x.left);
          if (x.op==="And") return left && expr(x.right);
          if (x.op==="Or") return left || expr(x.right);
          return cast(binary(x.op,left,expr(x.right)),x.ty);
        }
        default: throw Error("Unsupported expression " + kind);
      }
    }
    function block(body) {
      const locals = new Map();
      scopes.push(locals);
      try {
        for (const statement of body) {
          tick();
          const [kind,x] = Object.entries(statement)[0];
          switch (kind) {
            case "Let": locals.set(x.name,copy(cast(expr(x.value),x.ty))); break;
            case "Expr": expr(x); break;
            case "Assign": {
              const t=x.target, value=expr(x.value);
              if (t.Identifier) binding(t.Identifier[0]).set(t.Identifier[0],copy(cast(value,t.Identifier[1])));
              else if (t.Index) { const [xs,i]=slot(t.Index); xs[i]=cast(value,t.Index.ty); }
              else if (t.MemberAccess) expr(t.MemberAccess.object).set(t.MemberAccess.member,copy(cast(value,t.MemberAccess.ty)));
              else throw Error("Unsupported assignment");
              break;
            }
            case "Return": return {value:x.value===null ? undefined : cast(expr(x.value),fn.return_type)};
            case "Break": case "Continue": return kind;
            case "If": {
              const signal=block(expr(x.condition) ? x.then_body : x.else_body);
              if (signal) return signal;
              break;
            }
            case "While":
              while (expr(x.condition)) {
                const signal=block(x.body);
                if (signal==="Break") break;
                if (signal && signal!=="Continue") return signal;
              }
              break;
            default: throw Error("Unsupported statement " + kind);
          }
        }
      } finally { scopes.pop(); }
    }
    return block(fn.body)?.value;
  }
  return invoke("main",[],0);
}
