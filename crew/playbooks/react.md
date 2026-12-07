---
name: react
title: React and Next.js: rule cards that hold on current versions
when: Changes to React components, hooks, Next.js routes, server actions, data loading or client bundles.
personas: performance, security, design
---
# React

Cards say which versions they apply to. Check `package.json` first: React version, Next version, and
whether React Compiler is on. `lint:` names a rule that enforces the card.

## Correctness (critical)
- **hooks-rules**: hooks at the top level, in the same order every render. lint: react-hooks/rules-of-hooks.
- **no-inner-components**: never define a component inside another; it remounts every render and loses
  focus and state.
- **derive-dont-sync**: compute values from props and state during render; no state + effect copies.
  `useEffect` only syncs with things outside React (subscriptions, DOM, timers) and cleans up.
- **events-in-handlers**: work caused by a user action runs in the event handler, not in an effect
  watching a flag.
- **keys**: stable ids as keys for lists that can change order; never the index there.
- **falsy-render**: `count && <X/>` renders `0`; use a ternary or `count > 0`. lint: react/jsx-no-leaked-render.
- **stale-async**: async results can arrive out of order; ignore stale responses (an id check or
  `AbortController`), including inside transitions.
- **hydration**: server and client render the same markup; no `Date.now()`, random values or browser checks
  in the first render; `suppressHydrationWarning` only on a known, single mismatch.

## Security on the server (critical; Next.js App Router)
- **actions-are-endpoints**: every server action and route handler validates input with a schema and checks
  authentication and authorization for the specific record, inside the action.
- **server-only**: secrets and server modules never reach client code; `import "server-only"` in them;
  only `NEXT_PUBLIC_` variables are public, so never put a secret there.
- **minimal-props**: pass client components only the fields they need; over-sending is a data leak, not
  just a performance cost.
- **no-shared-request-state**: never keep per-request or per-user data in module variables; concurrent
  requests will see each other's data.
- **cache-safety**: never cache per-user, error or authenticated responses where others can get them.

## Data loading (critical)
- **no-waterfalls**: start independent requests together (`Promise.all`), as early as possible; await
  inside the branch that needs the result; check cheap conditions before slow ones.
- **server-first**: load data in server components or loaders, not chains of client effects; sibling
  server components fetch in parallel instead of parent-then-child.
- **stream**: wrap slow parts in `Suspense` so the page shell shows first (not for content needed for
  layout or SEO); error boundaries (`error.tsx`) per route segment with a retry.
- **dedupe**: `React.cache` for per-request deduplication (Next already dedupes `fetch`); bounded caches
  only (an unbounded module `Map` is a memory leak on a server).

## Bundle (high)
- **no-barrels**: import from the module, not a barrel that pulls a whole library (Next:
  `optimizePackageImports`). lint: no-restricted-imports / import plugins.
- **lazy-heavy**: heavy, rarely used components through dynamic import. Next 15+: `ssr: false` is only
  allowed in client components.
- **check-cost**: look at what a new dependency adds to the client bundle before keeping it.
- **third-party-late**: analytics and widgets load after hydration (`next/script` strategies).
- **images-fonts**: the framework's image component with real `sizes`; `next/font` or preloaded, subset fonts.

## State (high)
- **where-state-lives**: server data in the server cache or a data library, not copied into a store; UI
  state as low as possible; shareable state (filters, tabs) in the URL; global stores only for truly
  global client state.
- **reducers-for-flows**: multi-step or many-flag state as a reducer or a discriminated union, not five
  booleans.
- **reset-with-key**: reset a subtree's state by changing its `key`, not with effects.

## Forms (high)
- **actions**: forms post to server actions or handlers and work before JavaScript loads where possible;
  `useActionState` / `useFormStatus` (React 19) for pending and errors; the server's validation is the source
  of truth, sharing one schema with the client.

## Rendering cost (medium; mostly automatic with React Compiler)
- With React Compiler on: don't add `useMemo`, `useCallback` or `memo` by hand unless you measured a cost.
- Without it: memoize only measured hot spots or values used as effect dependencies; keep effect
  dependencies primitive (`user.id`, not `user`).
- **transitions**: `startTransition` / `useDeferredValue` for expensive non-urgent updates (filtering while
  typing); high-frequency values (pointer position, scroll) in refs or CSS, not state.
- **long-lists**: virtualize, or `content-visibility: auto` with an intrinsic size.

## Composition (medium)
- **no-boolean-modes**: don't grow a component with mode flags; use explicit variants or compound
  components (`Composer.Input`, `Composer.Submit`) sharing a provider.
- **providers-own-state**: the provider is the only place that knows where state comes from; memoize the
  context value (unless React Compiler is on).
- React 19: `ref` is a normal prop, `forwardRef` is not needed; `use(Context)` and `useContext` both work.

## Check before done
- Type check and production build pass; no hydration, key or act warnings in the console.
- The ui playbook's checks for anything people see. Size 2+: the performance persona reviews data loading
  and bundle changes; security reviews server actions and route handlers.

## Memory
- The project's data library, state approach, React and Next versions and folder conventions are facts:
  record them so nobody rediscovers them.
