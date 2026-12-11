## Why

The startup trust grant and subprocess sandbox use the root `$GROW_HOME/trust.toml`, while the runtime configuration and skill loaders read a different file under `state/`. A persisted grant must authorize project settings consistently at startup.

## What Changes

Read the same root trust store during startup and runtime configuration discovery. Exercise trusted project layering using the supported provider options and the root trust store.
