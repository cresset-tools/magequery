# Changelog

## Shipped without a changelog entry

These reached `main` between 2026-09-04 and 2026-09-05 and ship with the next
release, but release-please never saw them: their commit subjects carried no
conventional-commit type, so they produced neither an entry nor a version bump.
Recorded here by hand because the commits are published and cannot be
relabelled. See "Releases: commit subjects are the changelog" in CLAUDE.md.

### Bug Fixes (di compile)

* **`**` in a parameter default was dropped entirely.** `2 ** 10` lexed as
  `2 * (*10)`, went opaque, and the default vanished — which turns an optional
  constructor parameter into a required one, and PHP then treats every earlier
  optional parameter as required too. ([9170acd69])
* **An array default containing an enum case was dropped entirely**, with the
  same consequence. `eval` cannot fold an enum case, and the verbatim fallback
  had no array arm. ([9170acd69])
* **A `float`-declared parameter kept an int value for a computed default.**
  `float $x = 2 ** 8` compiled to `256` where Magento records `256.0`. PHP
  coerces folded literal arithmetic into the declared type but not an
  expression touching a named constant. ([8c23d6a55])
* **Floats in compiled metadata used full round-trip precision.** `0.1 + 0.2`
  was written `0.30000000000000004`; Magento sets `serialize_precision = 14` in
  `app/bootstrap.php` before compiling, so it writes `0.3`. ([8c23d6a55])
* **Intersection type members were emitted in source order.** Laminas sorts
  them, so `Zebra&Alpha` must render `\Alpha&\Zebra`; 213 intersection
  signatures exist in a stock install. Also `-0.0` lost its sign.
  ([dea652636])
* **Plugin-list keys were not canonicalised.** A miscased built-in
  (`implements \arrayaccess`) leaked into every generated `*plugin-list.php`
  as a key of its own and took the built-in's ancestors with it, dropping
  `Traversable`. `interception.php` already canonicalised; the plugin-list path
  did not. ([3391bffb7])

### Other

* **`di verify`** no longer reports plugin-list key ORDER as a difference. Those
  sections are lookup maps that `PluginList` only reads by key, so order is not
  observable; `--strict-ordering` still demands exact bytes. ([7c51478f3])
* Oracle-grounded compile fixtures, a verifier that diffs them against a real
  `setup:di:compile`, and differential fuzzing against the same oracle — which
  is how the two float bugs above were found. ([9170acd69], [8c23d6a55])

[9170acd69]: https://github.com/cresset-tools/magequery/commit/9170acd69
[acba229b8]: https://github.com/cresset-tools/magequery/commit/acba229b8
[3391bffb7]: https://github.com/cresset-tools/magequery/commit/3391bffb7
[dea652636]: https://github.com/cresset-tools/magequery/commit/dea652636
[7c51478f3]: https://github.com/cresset-tools/magequery/commit/7c51478f3
[8c23d6a55]: https://github.com/cresset-tools/magequery/commit/8c23d6a55


## [0.31.3](https://github.com/cresset-tools/magequery/compare/magequery-v0.31.2...magequery-v0.31.3) (2026-12-17)


### Bug Fixes

* **magequery:** only refuse preferences the store's Magento checks ([eff3559](https://github.com/cresset-tools/magequery/commit/eff3559993f57b3fac7326af77f99ac4087f9f31))

## [0.31.2](https://github.com/cresset-tools/magequery/compare/magequery-v0.31.1...magequery-v0.31.2) (2026-12-15)


### Bug Fixes

* **magecommand:** explain primary-first plugin lists in di verify ([#276](https://github.com/cresset-tools/magequery/issues/276)) ([aca38d1](https://github.com/cresset-tools/magequery/commit/aca38d16bbeb74d0d78917a6db9d8de42a42deb2))

## [0.31.1](https://github.com/cresset-tools/magequery/compare/magequery-v0.31.0...magequery-v0.31.1) (2026-12-13)


### Bug Fixes

* **magequery:** accept an object for autoload.files in installed.json ([de29fdd](https://github.com/cresset-tools/magequery/commit/de29fddcca467655fca5f9586d6b9d52c02ef0a9))
* **magequery:** drop rkyv by building lightningcss without default features ([31a54af](https://github.com/cresset-tools/magequery/commit/31a54af7d1e2c7609619f922e96917d013f28d26))
* **magequery:** update serde_json past three RustSec advisories ([4207f8c](https://github.com/cresset-tools/magequery/commit/4207f8cc4f828eecfd24742faf7987e37de14a30))

## [0.31.0](https://github.com/cresset-tools/magequery/compare/magequery-v0.30.2...magequery-v0.31.0) (2026-12-02)


### Features

* **magecommand:** db status for integration-test installs ([c02e15d](https://github.com/cresset-tools/magequery/commit/c02e15d4717aa04b3d22fa82888c4c586fc32a7b))
* **magecommand:** dev upgrade --timings ([#264](https://github.com/cresset-tools/magequery/issues/264)) ([6931361](https://github.com/cresset-tools/magequery/commit/693136166825a11f992c3493ca4edaa3f56c30c6))
* **magequery:** deprecate db status in favour of magecommand db status ([292ba89](https://github.com/cresset-tools/magequery/commit/292ba890923f9604b5d0c54cdd5599a84f5b9c01))

## [0.30.2](https://github.com/cresset-tools/magequery/compare/magequery-v0.30.1...magequery-v0.30.2) (2026-11-30)


### Performance Improvements

* **magecommand:** dev upgrade prefills the plugin list, fixes chained DI constants, ports Loki's recurring ([#258](https://github.com/cresset-tools/magequery/issues/258)) ([d0dd2ab](https://github.com/cresset-tools/magequery/commit/d0dd2ab8ed056cb93db5030f015cd2aff658b426))

## [0.30.1](https://github.com/cresset-tools/magequery/compare/magequery-v0.30.0...magequery-v0.30.1) (2026-11-30)


### Bug Fixes

* **magequery:** place a plugin by its earliest type node, not its first file ([#259](https://github.com/cresset-tools/magequery/issues/259)) ([e0f5fb5](https://github.com/cresset-tools/magequery/commit/e0f5fb54e13f8eceb9c69aa99cd43221045ce7f4))

## [0.30.0](https://github.com/cresset-tools/magequery/compare/magequery-v0.29.0...magequery-v0.30.0) (2026-11-27)


### ⚠ BREAKING CHANGES

* **magecommand:** `dev upgrade --php` is now `--php-command`, with no default of `php`; without PHP the command exits 2 instead of failing. The JSON report gains php_work, recurring_php and php_missing.

### Features

* **magecommand:** a di compile rejection carries its file, line and message ([cabe1ee](https://github.com/cresset-tools/magequery/commit/cabe1eede86528540f8f646e8702b394f37b6799))
* **magecommand:** compute the developer-mode interception cache entry ([213389b](https://github.com/cresset-tools/magequery/commit/213389bda39f362a1fc78f840b1e51d63b67e017))
* **magecommand:** dev upgrade fills the file cache too ([1c5e251](https://github.com/cresset-tools/magequery/commit/1c5e2516c5880039ce36f1b2c25bc5e0e8a04e57))
* **magecommand:** dev upgrade fills the global DI config cache too ([46589b9](https://github.com/cresset-tools/magequery/commit/46589b9ebe0816dc976a09372c268493f9cec493))
* **magecommand:** dev upgrade fills the interception cache before PHP boots ([14248c8](https://github.com/cresset-tools/magequery/commit/14248c8241f901c697215b1793465263162f4d8a))
* **magecommand:** dev upgrade runs PHP only for PHP code ([1edbb6b](https://github.com/cresset-tools/magequery/commit/1edbb6b4095bf0689038d6115869b865556f63e5))
* **magecommand:** render Mage-OS's compiled interceptors natively ([6e16592](https://github.com/cresset-tools/magequery/commit/6e16592ec43f41e66692d497915f0f9283c83b73))
* **magequery:** doctor --format github, gitlab and sarif ([0ab46ea](https://github.com/cresset-tools/magequery/commit/0ab46ea800beb7f06258738c416d3898b2b00b7b))


### Performance Improvements

* **magecommand:** dev upgrade writes generated/code natively ([6b96b25](https://github.com/cresset-tools/magequery/commit/6b96b251c69817a2f7c72b1521d4be56d86f29a0))
* **magecommand:** fill dev upgrade's caches in ~50 ms instead of ~300 ([43a3f61](https://github.com/cresset-tools/magequery/commit/43a3f6105cd2284f7b6252d8f064633360548e71))
* **magequery:** merge the per-area DI configs in parallel ([60638bb](https://github.com/cresset-tools/magequery/commit/60638bb7999ff0c5d667cc5ed1d61939570348ba))

## [0.29.0](https://github.com/cresset-tools/magequery/compare/magequery-v0.28.0...magequery-v0.29.0) (2026-11-26)


### Features

* **magecommand:** di compile --fail-on lost-arguments ([1ef35e0](https://github.com/cresset-tools/magequery/commit/1ef35e05b3ecbea6d57f0c9ba9d9bd3b4d7062d8))
* **magequery:** doctor --fail-on-warnings and static verify --byte-exact-css ([17b6148](https://github.com/cresset-tools/magequery/commit/17b61486a2d5c1443d4afe5d628ffb3c6db6d0dc))
* **magequery:** Magento::doctor_check, a doctor run that decides pass or fail ([50c824c](https://github.com/cresset-tools/magequery/commit/50c824c91de075762557636a095aa0902ec31775))


### Bug Fixes

* **magecommand:** di compile refuses the di.xml setup:di:compile refuses ([2be287b](https://github.com/cresset-tools/magequery/commit/2be287b8f710671810f35498b4d15132db3b5719))

## [0.28.0](https://github.com/cresset-tools/magequery/compare/magequery-v0.27.6...magequery-v0.28.0) (2026-11-25)


### Features

* **magecommand:** db, config, theme and queue status ([23f7753](https://github.com/cresset-tools/magequery/commit/23f7753ea966abf7eaafe02df1dd5801888b8eee))
* **magecommand:** dev upgrade cleans env.php and checks write permissions ([2e58626](https://github.com/cresset-tools/magequery/commit/2e586265dd9a2fdcbdd4d0697c786d573a056523))
* **magecommand:** dev upgrade, a fast setup:upgrade for development ([9c885dc](https://github.com/cresset-tools/magequery/commit/9c885dcaf60780201937f82151e38d04ebbccc32))
* **magequery:** decide natively whether a dev setup:upgrade needs PHP ([0f594a9](https://github.com/cresset-tools/magequery/commit/0f594a94145b6b42a0e7ad5ebfba71cfcb836b7e))
* **magequery:** port Mage-OS 4.0's constructor side-effect scan for lazyTypes ([145b410](https://github.com/cresset-tools/magequery/commit/145b4106ca698e2d2b8ff938b42d8c34b437417c))
* **magequery:** port setup:upgrade's env.php cleanup and MEMORY truncation ([f9873f5](https://github.com/cresset-tools/magequery/commit/f9873f5c145df62688484df6a417b69041c729a6))
* **magequery:** write Mage-OS 4.0's area files as differences from global ([fe01bfe](https://github.com/cresset-tools/magequery/commit/fe01bfe2559b967adca33955b66140fa77a240e1))
* **magequery:** write Mage-OS's lazyTypes allow-list in di compile ([d31770e](https://github.com/cresset-tools/magequery/commit/d31770e927a8cc377512e0c479e8b70010110c3f))


### Bug Fixes

* **magequery:** key incremental compiles and di digest on the compile settings ([380a532](https://github.com/cresset-tools/magequery/commit/380a532da7d2c9c25f9164339fe08ed589262d4b))
* **magequery:** move to quick-xml 0.42 for RUSTSEC-2026-0194 and 0195 ([6ed2e12](https://github.com/cresset-tools/magequery/commit/6ed2e124214812c280d19463e6fb38adee8dc9b9))
* **magequery:** recognise the short 'redis' cache backend ([09e8cd5](https://github.com/cresset-tools/magequery/commit/09e8cd52079a4a2c825ad55c57c9f3623f6f130d))

## [0.27.6](https://github.com/cresset-tools/magequery/compare/magequery-v0.27.5...magequery-v0.27.6) (2026-11-24)


### Bug Fixes

* **magequery:** resolve fused plugin classes per scope ([c26cabd](https://github.com/cresset-tools/magequery/commit/c26cabdcebe79ae3738142b102354f54051bd1c2))

## [0.27.5](https://github.com/cresset-tools/magequery/compare/magequery-v0.27.4...magequery-v0.27.5) (2026-11-24)


### Bug Fixes

* **magecommand:** bundle a .min file's plain twin once in sorted order ([#224](https://github.com/cresset-tools/magequery/issues/224)) ([e512152](https://github.com/cresset-tools/magequery/commit/e51215236a94f1c60d320626a197a37d97de228a))
* **magequery:** bump url to 2.5.9 for RUSTSEC-2026-0592 ([eae99ee](https://github.com/cresset-tools/magequery/commit/eae99eed55b49ef7ce2ba5da7d8159f6a7bec0b8))
* **magequery:** treat Type|null constructor params as class types in di compile ([eb64956](https://github.com/cresset-tools/magequery/commit/eb649567bb302418346a3890c0caa26e101dc90d))

## [0.27.4](https://github.com/cresset-tools/magequery/compare/magequery-v0.27.3...magequery-v0.27.4) (2026-11-20)


### Performance Improvements

* **magecommand:** read each static source file once per deploy ([5c58c0f](https://github.com/cresset-tools/magequery/commit/5c58c0ffa3af4e530ae2034ee8a323d7385cbf47))

## [0.27.3](https://github.com/cresset-tools/magequery/compare/magequery-v0.27.2...magequery-v0.27.3) (2026-11-20)


### Bug Fixes

* **magequery:** build the macOS release without brew bundle exec ([3e22b51](https://github.com/cresset-tools/magequery/commit/3e22b51c0b22fb95670474f4707b90a74cb4a838))

## [0.27.2](https://github.com/cresset-tools/magequery/compare/magequery-v0.27.1...magequery-v0.27.2) (2026-11-20)


### Performance Improvements

* **magequery:** cut the di compile's serial and repeated work ([36c2538](https://github.com/cresset-tools/magequery/commit/36c25384f38431d1c9310da3e9c7962e77e15336))
* **magequery:** let go of a round's results before rebuilding them ([bd13764](https://github.com/cresset-tools/magequery/commit/bd137646ea8da1e8c0890b22f89bfe5b253f3c03))
* **magequery:** use mimalloc in the magequery and magecommand binaries ([e81fe51](https://github.com/cresset-tools/magequery/commit/e81fe51e16464ae0d840e43c2fea6baca7e49770))

## [0.27.1](https://github.com/cresset-tools/magequery/compare/magequery-v0.27.0...magequery-v0.27.1) (2026-11-19)


### Bug Fixes

* **magequery:** expand Swissup_Rtl's // [@modrtl](https://github.com/modrtl) placeholder in LESS sources ([8796856](https://github.com/cresset-tools/magequery/commit/87968563544ea9bec56bd6fdbf10c15d6b7b6030))
* **magequery:** let [@supports](https://github.com/supports) nested in a reference-imported ruleset render ([046c0a8](https://github.com/cresset-tools/magequery/commit/046c0a8cc3e3133dcf960bee15ebacaf90037ca8))

## [0.27.0](https://github.com/cresset-tools/magequery/compare/magequery-v0.26.0...magequery-v0.27.0) (2026-11-19)


### Features

* **magecommand:** --symlink dir links identical package directories ([#200](https://github.com/cresset-tools/magequery/issues/200)) ([6cc5c7e](https://github.com/cresset-tools/magequery/commit/6cc5c7e90e79cfdc07910f78a2e354e47125a71d))
* **magequery:** doctor baseline, as phpstan's ([#198](https://github.com/cresset-tools/magequery/issues/198)) ([9746a03](https://github.com/cresset-tools/magequery/commit/9746a032b3174e560a786ef9b27bfccc2f9089fc))


### Performance Improvements

* **magequery:** build custom areas in the same parallel batch as the fixed ones ([e27f89a](https://github.com/cresset-tools/magequery/commit/e27f89a14d8e38d9c01d7cb38ab7b65890800f8f))
* **magequery:** find second-order generated classes without the area files ([9b74f67](https://github.com/cresset-tools/magequery/commit/9b74f67917a83eafa1debbcee53d39706a21a12e))
* **magequery:** index the plugin walk's processed chains ([e24870a](https://github.com/cresset-tools/magequery/commit/e24870abf48eec492156133ad7e47de05e6ebea2))
* **magequery:** run the fused compile's scope-chain passes in parallel ([f4f2ba6](https://github.com/cresset-tools/magequery/commit/f4f2ba6dad1263f40a8e46773e76920b54877132))

## [0.26.0](https://github.com/cresset-tools/magequery/compare/magequery-v0.25.1...magequery-v0.26.0) (2026-11-16)


### Features

* **magequery:** check theme and queue registration natively ([70cca89](https://github.com/cresset-tools/magequery/commit/70cca891da18e12f2eb219f4f091346c09ecb6e9))
* **magequery:** db status, a native setup:db:status ([db86ad8](https://github.com/cresset-tools/magequery/commit/db86ad87ceb43ad897f9b314faffc93b89522b5f))
* **magequery:** doctor lints for setup patches and db_schema keys ([7e9de82](https://github.com/cresset-tools/magequery/commit/7e9de82e1a4f3d5a13c5303c9880dfbd353fb9e8))
* **magequery:** expose the env.php array parser and add a writer ([01bbd27](https://github.com/cresset-tools/magequery/commit/01bbd27564ade07fa085852d7156b62214f7e253))
* **magequery:** native app:config:status ([2311f59](https://github.com/cresset-tools/magequery/commit/2311f5969fbb4fd5a98d707ee0b53504bd9c2e0e))
* **magequery:** say whether each schema change can run without maintenance ([8fd524d](https://github.com/cresset-tools/magequery/commit/8fd524dd58d74b33c20853013563446036ecd2cd))


### Bug Fixes

* **magecommand:** stop printing the unresolvable-class note on di compile ([d9a4bc6](https://github.com/cresset-tools/magequery/commit/d9a4bc6d1d5b038d9b3b6ce8445d9f3803fbef41))
* **magequery:** discover app/code modules behind symlinks ([7fa7b55](https://github.com/cresset-tools/magequery/commit/7fa7b55e070680a43f721e9639dac7baa7ca05cb))
* **magequery:** honour a modules section in env.php ([e62a817](https://github.com/cresset-tools/magequery/commit/e62a81756e26f60557118239d4e99669c281b290))
* **magequery:** read PHP array keys and double-quoted strings as PHP does ([8262c1c](https://github.com/cresset-tools/magequery/commit/8262c1ce0df275a39a1a55c2a8e5090aeb6be78e))
* **magequery:** read PHP heredocs as one string ([c1b6987](https://github.com/cresset-tools/magequery/commit/c1b69870682ac6b4ab6177bd017ac4d7e5b75280))
* **magequery:** update locked dependencies ([c41b9c7](https://github.com/cresset-tools/magequery/commit/c41b9c7d1bd3456cc5bb1053c9a2be96b0751f72))

## [0.25.1](https://github.com/cresset-tools/magequery/compare/magequery-v0.25.0...magequery-v0.25.1) (2026-11-09)


### Performance Improvements

* **magecommand:** cap in-flight packages per group at one per thread ([#181](https://github.com/cresset-tools/magequery/issues/181)) ([50cdef6](https://github.com/cresset-tools/magequery/commit/50cdef6a60e9777ad02e535a2e6d9427d317fa5b))

## [0.25.0](https://github.com/cresset-tools/magequery/compare/magequery-v0.24.1...magequery-v0.25.0) (2026-11-09)


### Features

* **magequery:** report a module defined in two directories, and refuse to compile it ([8bb01fd](https://github.com/cresset-tools/magequery/commit/8bb01fdb0249761d9854f1f2f043acb127824cf4))


### Bug Fixes

* **magecommand:** implement InterceptorInterface in fused interceptors ([8f96959](https://github.com/cresset-tools/magequery/commit/8f96959ab50f3221447c80c2b88c81fa13d85f97))


### Performance Improvements

* **magecommand:** compile each LESS entry once per run, not per locale ([#180](https://github.com/cresset-tools/magequery/issues/180)) ([88851a3](https://github.com/cresset-tools/magequery/commit/88851a326e6c0dc7ddd9dba02ff2155de8880f3f))
* **magecommand:** exclusive-create static files instead of unlink + write ([#177](https://github.com/cresset-tools/magequery/issues/177)) ([1bc0991](https://github.com/cresset-tools/magequery/commit/1bc09913bddbbf0536aaa50e7734c243cef24587))
* **magecommand:** faster static deploy with lower peak memory ([#176](https://github.com/cresset-tools/magequery/issues/176)) ([436ec5f](https://github.com/cresset-tools/magequery/commit/436ec5fd529926ec516a87036b74264c87585f8f))
* **magecommand:** memoize SRI hashes, one mkdir per dir, faster JSON escaping ([#179](https://github.com/cresset-tools/magequery/issues/179)) ([4bda883](https://github.com/cresset-tools/magequery/commit/4bda883b8803d1dc31030ef17852a331782aa00d))

## [0.24.1](https://github.com/cresset-tools/magequery/compare/magequery-v0.24.0...magequery-v0.24.1) (2026-11-04)


### Bug Fixes

* drop the x86_64-apple-darwin target everywhere ([3b5f6a5](https://github.com/cresset-tools/magequery/commit/3b5f6a58f4127983fc62d9b5852a308d9467c40e))

## [0.24.0](https://github.com/cresset-tools/magequery/compare/magequery-v0.23.0...magequery-v0.24.0) (2026-11-04)


### Features

* **magecommand:** compile a never-installed root with --all-modules and --extra-app-code ([8d69b1f](https://github.com/cresset-tools/magequery/commit/8d69b1f721a2b907c076687bb97f58e6fb6698e9))
* **magequery:** doctor E1006 flags a config.php module order Magento wouldn't write ([1c8470f](https://github.com/cresset-tools/magequery/commit/1c8470ff731673421b0309898487e5bb2abef162))


### Bug Fixes

* **magequery:** read module.xml's &lt;sequence&gt; the way Magento does ([80710b4](https://github.com/cresset-tools/magequery/commit/80710b459245e28d79a1afd9d10b5583951f8b0d))

## [0.23.0](https://github.com/cresset-tools/magequery/compare/magequery-v0.22.0...magequery-v0.23.0) (2026-11-04)


### Features

* **magequery:** add csp command for the csp_whitelist.xml whitelist ([3269567](https://github.com/cresset-tools/magequery/commit/3269567a91cd0e60bfc699b71d6fbe39ffdba1b6))
* **magequery:** publish magecommand as its own Packagist package ([cfc20a6](https://github.com/cresset-tools/magequery/commit/cfc20a6fd794a7deb0af8255f015c178fd6054ee))


### Bug Fixes

* **magequery:** push cresset/magecommand with the app token, not GITHUB_TOKEN ([1c83e56](https://github.com/cresset-tools/magequery/commit/1c83e5609148ece747aaa856f64fb99e621489f1))

## [0.22.0](https://github.com/cresset-tools/magequery/compare/magequery-v0.21.0...magequery-v0.22.0) (2026-11-02)


### Features

* **magecommand:** di verify --strict-fallback forbids the runtime-reflection fallback ([bcc17f6](https://github.com/cresset-tools/magequery/commit/bcc17f65a6d090bf0fd6edf2760335a3e9e4dc03))
* **magequery:** doctor flags class names whose letter case differs from the declaration ([#169](https://github.com/cresset-tools/magequery/issues/169)) ([bc030cb](https://github.com/cresset-tools/magequery/commit/bc030cb6aaefcb5c046589caebf3078ed10756d1))


### Bug Fixes

* **magecommand:** di verify fails on NULL arguments rows and stops excusing real changes ([#166](https://github.com/cresset-tools/magequery/issues/166)) ([382a561](https://github.com/cresset-tools/magequery/commit/382a561a8dbb56d06ed34a663c01d966e38e6580))
* **magecommand:** explain setup/src classes a pre-2.4.8 reference leaves out of the DI config ([#168](https://github.com/cresset-tools/magequery/issues/168)) ([48710cf](https://github.com/cresset-tools/magequery/commit/48710cf76333ee538d036bc452a20ba55bc1a3e2))
* **magecommand:** omit an unresolvable constructor's arguments key instead of writing NULL ([#167](https://github.com/cresset-tools/magequery/issues/167)) ([423186f](https://github.com/cresset-tools/magequery/commit/423186fe9eb7b9e740c58a998135f7b8166c2917))
* **magecommand:** say why a type loses its di.xml arguments, and that it can crash ([8059826](https://github.com/cresset-tools/magequery/commit/8059826f5b5dc6ce3f22d9c6d014e157aa14bba3))
* **magequery:** never panic on a database row that doesn't fit its type ([#164](https://github.com/cresset-tools/magequery/issues/164)) ([c0394ba](https://github.com/cresset-tools/magequery/commit/c0394baefa76c33a990e3aa04e8c727c3d1fa25e)), closes [#108](https://github.com/cresset-tools/magequery/issues/108)

## [0.21.0](https://github.com/cresset-tools/magequery/compare/magequery-v0.20.3...magequery-v0.21.0) (2026-10-30)


### Features

* **doctor:** judge missing classes by reachability, and give every lint a code ([#163](https://github.com/cresset-tools/magequery/issues/163)) ([5301d50](https://github.com/cresset-tools/magequery/commit/5301d5073756437b779c34f4801291aa2178cbb6))
* **magecommand:** color help, reports and diagnostics with magequery's palette ([3c0c6a9](https://github.com/cresset-tools/magequery/commit/3c0c6a935998a062bee840988e226131d8976ec7))


### Bug Fixes

* **magecommand:** export argument-less `new X()` constructor defaults as objects ([#162](https://github.com/cresset-tools/magequery/issues/162)) ([e4ea980](https://github.com/cresset-tools/magequery/commit/e4ea980792a7bdd0a2a3ddcff3dd34027ff183eb))
* **magecommand:** load the traits of classes outside the compile scan ([#160](https://github.com/cresset-tools/magequery/issues/160)) ([ddaadf5](https://github.com/cresset-tools/magequery/commit/ddaadf5b66d840a31615176dd75ffc381eda24be))
* **magequery:** decode XML entities in attribute values ([#161](https://github.com/cresset-tools/magequery/issues/161)) ([ef4bf33](https://github.com/cresset-tools/magequery/commit/ef4bf33442be6d3bbef03645c64c31a7bd30fd51))

## [0.20.3](https://github.com/cresset-tools/magequery/compare/magequery-v0.20.2...magequery-v0.20.3) (2026-10-30)


### Bug Fixes

* **magecommand:** key interception.php by the name as given, not the declared case ([#157](https://github.com/cresset-tools/magequery/issues/157)) ([6a09eb9](https://github.com/cresset-tools/magequery/commit/6a09eb96e791520922879b4b1cb2546aabe85825))

## [0.20.2](https://github.com/cresset-tools/magequery/compare/magequery-v0.20.1...magequery-v0.20.2) (2026-10-22)


### Bug Fixes

* **magecommand:** stop fingerprinting env.php, it is not a compile input ([#154](https://github.com/cresset-tools/magequery/issues/154)) ([fc7ec83](https://github.com/cresset-tools/magequery/commit/fc7ec83de5cc43a377532020bf2aee4d893e3bb3))
* **magequery:** only count template uses Magento applies, and keep their conditions and class ([384fb02](https://github.com/cresset-tools/magequery/commit/384fb02e27efbce488195ad3ae2a23bee5e0d379))

## [0.20.1](https://github.com/cresset-tools/magequery/compare/magequery-v0.20.0...magequery-v0.20.1) (2026-10-19)


### Bug Fixes

* **magecommand:** compile the branch a class_exists() guard actually takes ([#150](https://github.com/cresset-tools/magequery/issues/150)) ([8aa5107](https://github.com/cresset-tools/magequery/commit/8aa5107f36dc25ae5125bfe2264f2ed27796bf9b))
* **magecommand:** fold a plugin's two type spellings the way the plugin list does ([#151](https://github.com/cresset-tools/magequery/issues/151)) ([2b4dc90](https://github.com/cresset-tools/magequery/commit/2b4dc90df53598aa2407c7727e49bb7191ae9841))
* **magequery:** count setTemplate actions and template arguments as template uses ([#148](https://github.com/cresset-tools/magequery/issues/148)) ([228fe28](https://github.com/cresset-tools/magequery/commit/228fe28c275be71f24162719d439ace90ef7dd18))
* **magequery:** read config.php's modules node in long array() syntax ([#153](https://github.com/cresset-tools/magequery/issues/153)) ([8d3e804](https://github.com/cresset-tools/magequery/commit/8d3e8048f72836c2873fcb5a0ae4527ec21ad047))

## [0.20.0](https://github.com/cresset-tools/magequery/compare/magequery-v0.19.4...magequery-v0.20.0) (2026-10-16)


### Features

* **magequery:** add sql, read-only SQL over Magento-aware virtual tables ([2e0a4b9](https://github.com/cresset-tools/magequery/commit/2e0a4b9139c4e71cee9ead70856abd3dc31b9c29))

## [0.19.4](https://github.com/cresset-tools/magequery/compare/magequery-v0.19.3...magequery-v0.19.4) (2026-10-14)


### Bug Fixes

* **magequery:** read a quoted or boolean module value in config.php ([#147](https://github.com/cresset-tools/magequery/issues/147)) ([420e672](https://github.com/cresset-tools/magequery/commit/420e672550f1cc8c7df1d9302c691dce5806bc27))
* **magequery:** read config.php's modules node in either quote style ([#143](https://github.com/cresset-tools/magequery/issues/143)) ([#145](https://github.com/cresset-tools/magequery/issues/145)) ([d187283](https://github.com/cresset-tools/magequery/commit/d18728362bce54b0327ef2fe6e659559032c044e))

## [0.19.3](https://github.com/cresset-tools/magequery/compare/magequery-v0.19.2...magequery-v0.19.3) (2026-10-14)


### Bug Fixes

* **magecommand:** count a module dropped from config.php as disabled ([#141](https://github.com/cresset-tools/magequery/issues/141)) ([38e0e50](https://github.com/cresset-tools/magequery/commit/38e0e505b31d14e23329f83df7cf82364041d95b))
* **magecommand:** stop static verify comparing sri-hashes.json content ([#144](https://github.com/cresset-tools/magequery/issues/144)) ([3df371b](https://github.com/cresset-tools/magequery/commit/3df371b2e374c1de2fe0d6102eb184e363b91cf9))

## [0.19.2](https://github.com/cresset-tools/magequery/compare/magequery-v0.19.1...magequery-v0.19.2) (2026-10-13)


### Bug Fixes

* **magecommand:** match the admin static deploy on the transitional Csp ([#139](https://github.com/cresset-tools/magequery/issues/139)) ([b38c46f](https://github.com/cresset-tools/magequery/commit/b38c46f41789995f11459de6acf5ff962735b9bd))

## [0.19.1](https://github.com/cresset-tools/magequery/compare/magequery-v0.19.0...magequery-v0.19.1) (2026-10-13)


### Bug Fixes

* **magecommand:** consume var/.regenerate, so bin/magento keeps the compiled tree ([#137](https://github.com/cresset-tools/magequery/issues/137)) ([174e601](https://github.com/cresset-tools/magequery/commit/174e6015b149def6545e49cb041492fcc16fb093))

## [0.19.0](https://github.com/cresset-tools/magequery/compare/magequery-v0.18.1...magequery-v0.19.0) (2026-10-12)


### Features

* **magecommand:** report a renamed plugin list that differs as one changed file ([#133](https://github.com/cresset-tools/magequery/issues/133)) ([a14b64f](https://github.com/cresset-tools/magequery/commit/a14b64f6057ce4ccd99f6ff97e5da60704d86927))
* **magequery:** doctor warns about disabled modules, and `--deny` makes a lint fail ([#134](https://github.com/cresset-tools/magequery/issues/134)) ([64aadcc](https://github.com/cresset-tools/magequery/commit/64aadcc67597ed087a5537b4f9d11cc13b2df515))


### Bug Fixes

* **magecommand:** plugin lists at the edges of disabled modules ([#136](https://github.com/cresset-tools/magequery/issues/136)) ([3183d00](https://github.com/cresset-tools/magequery/commit/3183d005f17521ea8ed6f614e92baeff6ad77bb1))

## [0.18.1](https://github.com/cresset-tools/magequery/compare/magequery-v0.18.0...magequery-v0.18.1) (2026-10-08)


### Bug Fixes

* **magecommand:** emit the interface every Extension implements, and keep `for` verbatim ([#130](https://github.com/cresset-tools/magequery/issues/130)) ([74eeef0](https://github.com/cresset-tools/magequery/commit/74eeef06ccb6c078e07417eedcb240bb949baee9))
* **magecommand:** fold DateTime's inherited constructor, and stop the rest lying ([#131](https://github.com/cresset-tools/magequery/issues/131)) ([6725b66](https://github.com/cresset-tools/magequery/commit/6725b664a0f98a5f625b5b3d90d8dca897f8898d))
* **magecommand:** give every area its global plugin baseline, and stop di verify excusing it ([#129](https://github.com/cresset-tools/magequery/issues/129)) ([7c4c69d](https://github.com/cresset-tools/magequery/commit/7c4c69d0405f15ab53c34fd20ddc78759cd76a32))
* **magecommand:** write sri-hashes.json where the store's Csp puts it ([d57b0c6](https://github.com/cresset-tools/magequery/commit/d57b0c6746889b265744a5bd95edf5633d0961b9))

## [0.18.0](https://github.com/cresset-tools/magequery/compare/magequery-v0.17.5...magequery-v0.18.0) (2026-10-08)


### Features

* **magecommand-php:** fold PHP core constants from a generated stub table ([#126](https://github.com/cresset-tools/magequery/issues/126)) ([730634b](https://github.com/cresset-tools/magequery/commit/730634bbd850e500eb0fe2ae6ac0d5d0f4fc148d))
* **magecommand:** di verify report leads with the unexplained differences ([#122](https://github.com/cresset-tools/magequery/issues/122)) ([70a6ace](https://github.com/cresset-tools/magequery/commit/70a6ace2798448d38bea807183715e4beb361159))
* **magecommand:** static deploy — the CssUrls package post-processor ([#119](https://github.com/cresset-tools/magequery/issues/119)) ([e060b57](https://github.com/cresset-tools/magequery/commit/e060b570151218ed92a32dd1abe61483436f5358))


### Bug Fixes

* **magecommand-engine:** an unreadable default degrades to reflection, not null ([#124](https://github.com/cresset-tools/magequery/issues/124)) ([9f06e5f](https://github.com/cresset-tools/magequery/commit/9f06e5f853d29c1cc09eb023eea54412ba770244))
* **magecommand-engine:** seed class constants used as constructor defaults ([#125](https://github.com/cresset-tools/magequery/issues/125)) ([63d5190](https://github.com/cresset-tools/magequery/commit/63d519079955a7db015f9494f4c0d24c3ae86ddf))
* **magecommand-less:** at-rule selector scoping follows the less.php version ([#117](https://github.com/cresset-tools/magequery/issues/117)) ([a84b8f9](https://github.com/cresset-tools/magequery/commit/a84b8f9c3707b5c83499b3f846573c8c119e4c84))
* **magecommand-php:** fold PHP_SAPI so the default is not injected as null ([#123](https://github.com/cresset-tools/magequery/issues/123)) ([f8effe8](https://github.com/cresset-tools/magequery/commit/f8effe80d1f1b6ca60f174ce4fc47bbf25042ef5))
* **magecommand:** an area overlay omitting sortOrder resets it to 0 ([0eca1a4](https://github.com/cresset-tools/magequery/commit/0eca1a47397928a36e447d5a8a03c740c0a1e191))
* **magecommand:** plugin lists keep global plugins where the framework does ([#120](https://github.com/cresset-tools/magequery/issues/120)) ([c5ae031](https://github.com/cresset-tools/magequery/commit/c5ae031831bab8a33b389361247df38f929d9400))
* **magecommand:** read plugin-list config scopes the way the generator does ([71a49bf](https://github.com/cresset-tools/magequery/commit/71a49bf4f38504c291e1c8de8346a289b2d8ff9d))
* **magecommand:** static verify — classify a bundle re-split as expected ([#116](https://github.com/cresset-tools/magequery/issues/116)) ([c473e57](https://github.com/cresset-tools/magequery/commit/c473e573184c47d0018508c03442ed7d133744f4))
* **magequery-core:** read installed.json whose empty autoload maps are [] ([#121](https://github.com/cresset-tools/magequery/issues/121)) ([9f83976](https://github.com/cresset-tools/magequery/commit/9f8397634eae9f7d23ca0f13eb4b7e3ae4157f5d))

## [0.17.5](https://github.com/cresset-tools/magequery/compare/magequery-v0.17.4...magequery-v0.17.5) (2026-09-03)


### Bug Fixes

* **magecommand:** di verify — resolve a generated name through its dispatch subject ([#112](https://github.com/cresset-tools/magequery/issues/112)) ([be6e786](https://github.com/cresset-tools/magequery/commit/be6e786455330dffd8f0cbed2d411b399a9bcc45))
* **magecommand:** static deploy — after-plugin exclude order, and non-ASCII js phrases ([#111](https://github.com/cresset-tools/magequery/issues/111)) ([e2b2b20](https://github.com/cresset-tools/magequery/commit/e2b2b20cbb9b6032061e934e982e2a725bc9c8b6))

## [0.17.4](https://github.com/cresset-tools/magequery/compare/magequery-v0.17.3...magequery-v0.17.4) (2026-09-02)


### Bug Fixes

* **magecommand:** di compile — `xsi:type="null"` unsets an argument, not passes null ([#107](https://github.com/cresset-tools/magequery/issues/107)) ([77381ca](https://github.com/cresset-tools/magequery/commit/77381caad1023e97852009e90ee0ee5161ad5758))

## [0.17.3](https://github.com/cresset-tools/magequery/compare/magequery-v0.17.2...magequery-v0.17.3) (2026-09-01)


### Bug Fixes

* **magecommand:** di compile — float defaults; di verify — five more client-store cases ([#105](https://github.com/cresset-tools/magequery/issues/105)) ([15fd8b3](https://github.com/cresset-tools/magequery/commit/15fd8b306102bc40a82ac80971a2493901614d2e))
* **magecommand:** di compile — PSR-0 paths for underscore class names, const classes outside the scan ([#104](https://github.com/cresset-tools/magequery/issues/104)) ([205aa2d](https://github.com/cresset-tools/magequery/commit/205aa2ddfe39c9976993d77caeacff2c99a4cb71))

## [0.17.2](https://github.com/cresset-tools/magequery/compare/magequery-v0.17.1...magequery-v0.17.2) (2026-08-31)


### Bug Fixes

* **magecommand:** di verify — explain disabled-module artifacts in a whole-tree diff ([#102](https://github.com/cresset-tools/magequery/issues/102)) ([b00c677](https://github.com/cresset-tools/magequery/commit/b00c6779139fb9516946ed58c3bf760b3376ed93))

## [0.17.1](https://github.com/cresset-tools/magequery/compare/magequery-v0.17.0...magequery-v0.17.1) (2026-08-28)


### Bug Fixes

* **magecommand:** di compile — canonicalize built-in type names ([#100](https://github.com/cresset-tools/magequery/issues/100)) ([a488844](https://github.com/cresset-tools/magequery/commit/a488844c7f5c43e6032758081b760d374ccb301a))
* **magecommand:** di verify — explain types disabled modules reach indirectly ([#99](https://github.com/cresset-tools/magequery/issues/99)) ([e2509c3](https://github.com/cresset-tools/magequery/commit/e2509c3fd48caca28c29ad83f6f37f61f621fa7e))

## [0.17.0](https://github.com/cresset-tools/magequery/compare/magequery-v0.16.0...magequery-v0.17.0) (2026-08-19)


### Features

* fieldset command, PHP template bindings, and agent-skill trigger fixes ([#95](https://github.com/cresset-tools/magequery/issues/95)) ([c64e7e0](https://github.com/cresset-tools/magequery/commit/c64e7e045f9dde39734f1d27630ee55719dfadc7))


### Bug Fixes

* **magecommand:** di compile — generate factories for area-scoped virtualTypes ([eb3d85e](https://github.com/cresset-tools/magequery/commit/eb3d85e44827d2101fc33419b6a9275991c9887f))

## [0.16.0](https://github.com/cresset-tools/magequery/compare/magequery-v0.15.0...magequery-v0.16.0) (2026-07-24)


### Features

* **magecommand:** less.php 3.x profile — 2.4.7 stores deploy their stylesheets ([#89](https://github.com/cresset-tools/magequery/issues/89)) ([d07f667](https://github.com/cresset-tools/magequery/commit/d07f667a591f2ca64979f8fcd65ce34f119ee2e1))


### Bug Fixes

* **magecommand-less:** 247 font shorthand — keep literal slash, divide via variable/paren ([#94](https://github.com/cresset-tools/magequery/issues/94)) ([e41e711](https://github.com/cresset-tools/magequery/commit/e41e711da7d83ac6b66722f3fc6132516449c346))
* **magecommand:** emit sri-hashes.json only when the store's Csp supports it ([#93](https://github.com/cresset-tools/magequery/issues/93)) ([be1896e](https://github.com/cresset-tools/magequery/commit/be1896ea9e57c4167828d5f0272eeefe38c70094))

## [0.15.0](https://github.com/cresset-tools/magequery/compare/magequery-v0.14.0...magequery-v0.15.0) (2026-07-24)


### Features

* **static-deploy:** --no-less / --no-js-bundle / --no-html-minify ([#88](https://github.com/cresset-tools/magequery/issues/88)) ([2ae8a92](https://github.com/cresset-tools/magequery/commit/2ae8a9234bfc24ff2dbd97a4897f8eb233f5c0a4))
* **static-deploy:** --symlink file (deployed copies symlink to source) ([#91](https://github.com/cresset-tools/magequery/issues/91)) ([4c4e556](https://github.com/cresset-tools/magequery/commit/4c4e556ccc93fbc4b859210fa46e7d54528f6587))

## [0.14.0](https://github.com/cresset-tools/magequery/compare/magequery-v0.13.0...magequery-v0.14.0) (2026-07-24)


### Features

* **magecommand:** `static verify` — the oracle harness for static deploy ([#83](https://github.com/cresset-tools/magequery/issues/83)) ([6651acc](https://github.com/cresset-tools/magequery/commit/6651accde52a9dad40d2cb70c36567c4c7386b04))


### Bug Fixes

* **magecommand:** model Hyva's compat-module fallback ([#85](https://github.com/cresset-tools/magequery/issues/85)) ([42234db](https://github.com/cresset-tools/magequery/commit/42234db8e5daaeba04dd6a009fb1e00d4412a9fa))
* **magecommand:** read deploy plugins PER AREA, and widen what we watch ([#84](https://github.com/cresset-tools/magequery/issues/84)) ([0d71606](https://github.com/cresset-tools/magequery/commit/0d71606d385cdcaafe0a1b5f88c19b46d84e09ef))
* **magecommand:** static deploy — byte parity with a real setup:static-content:deploy ([#81](https://github.com/cresset-tools/magequery/issues/81)) ([67245fd](https://github.com/cresset-tools/magequery/commit/67245fd5a5a9c43119b14b70ada0db5c9ffece13))
* **magecommand:** static deploy silent by default, --verbose surfaces LESS diagnostics ([#79](https://github.com/cresset-tools/magequery/issues/79)) ([09f6036](https://github.com/cresset-tools/magequery/commit/09f60362732a29304e4dbbda5b40903c9e201f0d))

## [0.13.0](https://github.com/cresset-tools/magequery/compare/magequery-v0.12.4...magequery-v0.13.0) (2026-07-22)


### Features

* **static-deploy:** expose an in-process deploy_to_disk API ([3b3f966](https://github.com/cresset-tools/magequery/commit/3b3f966ea85d4b3267a8c4dee4f87666b874dbbb))


### Bug Fixes

* **magecommand-less:** static deploy — pass remote/[@import](https://github.com/import) url() CSS through (less.php parity) ([#77](https://github.com/cresset-tools/magequery/issues/77)) ([5f31bf3](https://github.com/cresset-tools/magequery/commit/5f31bf3dd5d69847128244b115896961fa3df7ad))
* **magecommand:** static deploy — a broken LESS entry warns instead of sinking the run ([#78](https://github.com/cresset-tools/magequery/issues/78)) ([2d2e505](https://github.com/cresset-tools/magequery/commit/2d2e50508126c153570512bcfb6dabfe00aca03f))

## [0.12.4](https://github.com/cresset-tools/magequery/compare/magequery-v0.12.3...magequery-v0.12.4) (2026-07-22)


### Bug Fixes

* **engine:** fused interceptor gets the ObjectManager from the singleton, not the constructor ([#74](https://github.com/cresset-tools/magequery/issues/74)) ([3011df4](https://github.com/cresset-tools/magequery/commit/3011df46fc2890310386ac523aa34bf0b59a38e2))

## [0.12.3](https://github.com/cresset-tools/magequery/compare/magequery-v0.12.2...magequery-v0.12.3) (2026-07-21)


### Bug Fixes

* **engine:** fused interceptor must not `return` in `: void` methods ([#72](https://github.com/cresset-tools/magequery/issues/72)) ([d9d7928](https://github.com/cresset-tools/magequery/commit/d9d7928ee41afcabc98b7437b92c423337976a32)), closes [#71](https://github.com/cresset-tools/magequery/issues/71)

## [0.12.2](https://github.com/cresset-tools/magequery/compare/magequery-v0.12.1...magequery-v0.12.2) (2026-07-21)


### Bug Fixes

* **engine:** fold generated classes into the from-empty scan universe ([#69](https://github.com/cresset-tools/magequery/issues/69)) ([bb7bd01](https://github.com/cresset-tools/magequery/commit/bb7bd018f4ab8c2b40adf803d8b451c2d594bc68)), closes [#67](https://github.com/cresset-tools/magequery/issues/67)

## [0.12.1](https://github.com/cresset-tools/magequery/compare/magequery-v0.12.0...magequery-v0.12.1) (2026-07-21)


### Bug Fixes

* **magecommand:** static deploy — discover src/-bundled themes (Hyvä admin) ([#65](https://github.com/cresset-tools/magequery/issues/65)) ([b1ea416](https://github.com/cresset-tools/magequery/commit/b1ea416a4309cc014b5244e6e8ed7d04a01a5a86))

## [0.12.0](https://github.com/cresset-tools/magequery/compare/magequery-v0.11.0...magequery-v0.12.0) (2026-07-21)


### Features

* **magecommand:** adminhtml area support (--area) across the static commands ([#61](https://github.com/cresset-tools/magequery/issues/61)) ([9887802](https://github.com/cresset-tools/magequery/commit/988780210457030824045fda68d3c210c481e845))
* **magecommand:** static deploy — the no-PHP setup:static-content:deploy finale ([#62](https://github.com/cresset-tools/magequery/issues/62)) ([501b56f](https://github.com/cresset-tools/magequery/commit/501b56f69899bd138aac0423fdeb9fd049e8ea6a))
* **magecommand:** static files — full byte-exact static-file placement ([#60](https://github.com/cresset-tools/magequery/issues/60)) ([b890b5b](https://github.com/cresset-tools/magequery/commit/b890b5ba553658e5df9ea9b1f7c44ce116c1e455))
* **magecommand:** static minify — .min.css/.min.js via lightningcss + oxc ([#58](https://github.com/cresset-tools/magequery/issues/58)) ([3984279](https://github.com/cresset-tools/magequery/commit/398427951c33e97cc85632704e88a579df76753d))


### Performance Improvements

* **magecommand:** di compile ~24% faster — parallelize input walks, borrow-not-clone ([#64](https://github.com/cresset-tools/magequery/issues/64)) ([8708408](https://github.com/cresset-tools/magequery/commit/8708408aa821b8f27b62a4942ce93b0deff7c28a))
* **magecommand:** static deploy 2.1x faster — parallelize render/write, fix nested-rayon scaling ([#63](https://github.com/cresset-tools/magequery/issues/63)) ([48ad6a2](https://github.com/cresset-tools/magequery/commit/48ad6a224152f8a0f5244f73457ac48040cd3695))

## [0.11.0](https://github.com/cresset-tools/magequery/compare/magequery-v0.10.1...magequery-v0.11.0) (2026-07-20)


### Features

* **magecommand-less:** pure-Rust LESS compiler + Magento theme CSS deploy (static less) ([#50](https://github.com/cresset-tools/magequery/issues/50)) ([7c19716](https://github.com/cresset-tools/magequery/commit/7c19716c0d08473c7a24ca070bf85dc42a4a9d34))
* **magecommand:** static bundle — byte-exact SCD JS bundling from source ([#57](https://github.com/cresset-tools/magequery/issues/57)) ([ef8e3a8](https://github.com/cresset-tools/magequery/commit/ef8e3a8387a1d6e6066a38832b7e924ac77d8661))
* **magecommand:** static less --file/--compress + Cresset_MagecommandLess bridge module ([#53](https://github.com/cresset-tools/magequery/issues/53)) ([606b2eb](https://github.com/cresset-tools/magequery/commit/606b2eb597c78129b843da7d7cc6997ce0d588d2))
* **magecommand:** static requirejs — byte-exact requirejs-config.js aggregation ([#54](https://github.com/cresset-tools/magequery/issues/54)) ([a7e322d](https://github.com/cresset-tools/magequery/commit/a7e322d393943a6674f2b433b3e26fd001fe73a7))
* **magecommand:** static requirejs — min-resolver + mixins siblings, byte-exact ([#56](https://github.com/cresset-tools/magequery/issues/56)) ([f30dabc](https://github.com/cresset-tools/magequery/commit/f30dabc3fb69f5abd5f51d879fbc29adf7397c57))
* ship magecommand in releases; magequery stays the bgx default-bin ([#55](https://github.com/cresset-tools/magequery/issues/55)) ([0d1fed3](https://github.com/cresset-tools/magequery/commit/0d1fed3388a8d7964581de3e463f99aea8873013))


### Performance Improvements

* **magecommand-less:** mixin candidate index, frame variable cache, extend prescan — 2.2x faster ([#52](https://github.com/cresset-tools/magequery/issues/52)) ([7193f85](https://github.com/cresset-tools/magequery/commit/7193f857fe63ef13634aedba2cab0833f09e3c34))

## [0.10.1](https://github.com/cresset-tools/magequery/compare/magequery-v0.10.0...magequery-v0.10.1) (2026-07-19)


### Bug Fixes

* **magecommand:** compile arguments for vtypes over self-generated bases ([#48](https://github.com/cresset-tools/magequery/issues/48)) ([10a47a7](https://github.com/cresset-tools/magequery/commit/10a47a75546afff106c6c1cd72bd7f0f7217c7ef))

## [0.10.0](https://github.com/cresset-tools/magequery/compare/magequery-v0.9.0...magequery-v0.10.0) (2026-07-18)


### Features

* **magecommand:** byte-exact `setup:di:compile` reproduction ([#44](https://github.com/cresset-tools/magequery/issues/44)) ([82b623c](https://github.com/cresset-tools/magequery/commit/82b623c76f69294e5e700f18bf9e98d811c27199))
* **magecommand:** `di compile --fused` — fused interceptors ([#46](https://github.com/cresset-tools/magequery/issues/46)) ([96b9c2d](https://github.com/cresset-tools/magequery/commit/96b9c2d70c79a29fec7960c3a44d0f53ad774e7d))
* **vscode:** server auto-update prompt + 0.2.0 release ([#43](https://github.com/cresset-tools/magequery/issues/43)) ([e2dd390](https://github.com/cresset-tools/magequery/commit/e2dd39052eae052bc2a7ef67df787d95faa5ec8e))

## [0.9.0](https://github.com/cresset-tools/magequery/compare/magequery-v0.8.0...magequery-v0.9.0) (2026-07-15)


### Features

* **vscode:** prompt to update the managed server binary ([#41](https://github.com/cresset-tools/magequery/issues/41)) ([e0eea6f](https://github.com/cresset-tools/magequery/commit/e0eea6f21a3b6b7ce3b0fb7fcbc6db5912b61cbf))

## [0.8.0](https://github.com/cresset-tools/magequery/compare/magequery-v0.7.0...magequery-v0.8.0) (2026-07-13)


### Features

* add PHTML template lookup ([#29](https://github.com/cresset-tools/magequery/issues/29)) ([adb5502](https://github.com/cresset-tools/magequery/commit/adb55026a4465ff1235044d4f8a0364c4d0fcde1))
* **lsp:** parity nits — short templates, column/route nav, two lints ([#33](https://github.com/cresset-tools/magequery/issues/33)) ([ff5e1bf](https://github.com/cresset-tools/magequery/commit/ff5e1bf7a51510674e057ea33c0ad3ac25d727b6))
* **lsp:** quick fixes for doctor diagnostics ([#26](https://github.com/cresset-tools/magequery/issues/26)) ([1c50eae](https://github.com/cresset-tools/magequery/commit/1c50eaecfe109fd66398fde770811da3f1abfd76))
* **lsp:** rename ACL ids, event names, block names across config + PHP ([#39](https://github.com/cresset-tools/magequery/issues/39)) ([7e153ff](https://github.com/cresset-tools/magequery/commit/7e153ff76122e7a852cd68f3b12c1a85f7031a40))

## [0.7.0](https://github.com/cresset-tools/magequery/compare/magequery-v0.6.0...magequery-v0.7.0) (2026-07-11)


### Features

* **lsp:** layout navigation, symbols, observer lens, table nav ([#24](https://github.com/cresset-tools/magequery/issues/24)) ([e842115](https://github.com/cresset-tools/magequery/commit/e8421150e7d19cb18e6a1acf5045cd667baff9bd))

## [0.6.0](https://github.com/cresset-tools/magequery/compare/magequery-v0.5.0...magequery-v0.6.0) (2026-07-10)


### Features

* analyze unsaved buffers — the VFS overlay ([#21](https://github.com/cresset-tools/magequery/issues/21)) ([d26e04d](https://github.com/cresset-tools/magequery/commit/d26e04de5835e41d6ebdf567b6353b31d0b042f8))
* **lsp:** context-aware completions ([#23](https://github.com/cresset-tools/magequery/issues/23)) ([6ff3b8c](https://github.com/cresset-tools/magequery/commit/6ff3b8c6849604c77797fa626b14fa8214e7bfd4))

## [0.5.0](https://github.com/cresset-tools/magequery/compare/magequery-v0.4.0...magequery-v0.5.0) (2026-07-10)


### Features

* LSP server + VS Code and Zed extensions ([#18](https://github.com/cresset-tools/magequery/issues/18)) ([ad42edc](https://github.com/cresset-tools/magequery/commit/ad42edcbad1f0f2da0a0b2093aef1fe029c5c64f))

## [0.4.0](https://github.com/cresset-tools/magequery/compare/magequery-v0.3.0...magequery-v0.4.0) (2026-07-08)


### Features

* add product media gallery and customer-groups command ([#14](https://github.com/cresset-tools/magequery/issues/14)) ([1e6ac1d](https://github.com/cresset-tools/magequery/commit/1e6ac1d06e7a278faed3f59fbabd6b4266768949))
* add product-links command (related/up-sell/cross-sell) ([#17](https://github.com/cresset-tools/magequery/issues/17)) ([0f8f4b6](https://github.com/cresset-tools/magequery/commit/0f8f4b63e7a6763af60615de196f6784c6f07bf3))

## [0.3.0](https://github.com/cresset-tools/magequery/compare/magequery-v0.2.0...magequery-v0.3.0) (2026-07-06)


### Features

* **composer:** declare native-binary metadata for bougie prefetch ([#10](https://github.com/cresset-tools/magequery/issues/10)) ([1a642be](https://github.com/cresset-tools/magequery/commit/1a642be73027f8cf05e0f0c6b174f20617531be6))

## [0.2.0](https://github.com/cresset-tools/magequery/compare/magequery-v0.1.0...magequery-v0.2.0) (2026-07-06)


### Features

* add `magequery skill` command emitting the agent SKILL.md ([3333531](https://github.com/cresset-tools/magequery/commit/33335315558a8c93d65e2fbf285a47f8d7c7b092))
* add `magequery skill` command emitting the agent SKILL.md ([b7e9cb5](https://github.com/cresset-tools/magequery/commit/b7e9cb56dcee3a374c7023ba1b7e91032fbb580f))

## 0.1.0 (2026-07-05)


### Miscellaneous Chores

* release magequery 0.1.0 ([0267dd7](https://github.com/cresset-tools/magequery/commit/0267dd76bf6ca43c6d0e794ebe48f09fa217c257))
