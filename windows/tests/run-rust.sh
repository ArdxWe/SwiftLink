#!/bin/sh
cd ../windows
exec cargo test --offline --locked cross_test -- --ignored --nocapture
