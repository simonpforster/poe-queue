# Changelog

## [0.3.0](https://github.com/simonpforster/poe-queue/compare/v0.2.0...v0.3.0) (2026-12-26)


### ⚠ BREAKING CHANGES

* **tracker:** drop poe-queue's own price history tables and the last trade-site leftovers ([#106](https://github.com/simonpforster/poe-queue/issues/106))
* **tracker:** take gem names, images and kinds from the tracker and poe2db ([#105](https://github.com/simonpforster/poe-queue/issues/105))
* **tracker:** price 21/20 gems from poe-trade-tracker only ([#103](https://github.com/simonpforster/poe-queue/issues/103))
* **tracker:** price trade links from poe-trade-tracker only, with no fallback ([#102](https://github.com/simonpforster/poe-queue/issues/102))

### Features

* **adapter:** add a client for poe-trade-tracker and accept ADR 0018 ([#101](https://github.com/simonpforster/poe-queue/issues/101)) ([974feff](https://github.com/simonpforster/poe-queue/commit/974feff9e2b86c33ade8f9bb8de07061d29ce5ae))
* **config:** make the register rate limit configurable ([#83](https://github.com/simonpforster/poe-queue/issues/83)) ([94d22b2](https://github.com/simonpforster/poe-queue/commit/94d22b20336d2111b4a02a5205b9fae33d2993a5))
* **config:** take durations with a unit and drop the unit from their names ([#73](https://github.com/simonpforster/poe-queue/issues/73)) ([c659579](https://github.com/simonpforster/poe-queue/commit/c6595790e9b8f24062489da8b5496619df4f727e))
* **gems:** take gem names from RePoE, with the tracker's item types as fallback ([#107](https://github.com/simonpforster/poe-queue/issues/107)) ([23a9c48](https://github.com/simonpforster/poe-queue/commit/23a9c48871e6f357e901ba3b321df4cdded6750a))
* **overlay:** add stream overlay settings and its secret link ([#110](https://github.com/simonpforster/poe-queue/issues/110)) ([903d07a](https://github.com/simonpforster/poe-queue/commit/903d07a02c5da0017974d3505719a18422638cb0))
* **overlay:** add the stream overlay page with live updates ([#112](https://github.com/simonpforster/poe-queue/issues/112)) ([3af55c3](https://github.com/simonpforster/poe-queue/commit/3af55c3ac1276ba4861f2b4c752fe0260e5542a8))
* **overlay:** show compact image tiles with a price badge ([#113](https://github.com/simonpforster/poe-queue/issues/113)) ([ca1d982](https://github.com/simonpforster/poe-queue/commit/ca1d982db7109cad6ed4d84324a5428a904aa004))
* **prices:** chart 21/20 gem entries from the tracker's history ([#114](https://github.com/simonpforster/poe-queue/issues/114)) ([c4d62c9](https://github.com/simonpforster/poe-queue/commit/c4d62c95d994c443548f77fe077208262eca7fc6))
* **prices:** chart catalogue entries from PoE2 Scout's history ([#109](https://github.com/simonpforster/poe-queue/issues/109)) ([9053875](https://github.com/simonpforster/poe-queue/commit/9053875896aa729cedae98158b395efe5147f437))
* **prices:** keep 21/20 gem searches alive from the board and overlay ([#115](https://github.com/simonpforster/poe-queue/issues/115)) ([1fe4466](https://github.com/simonpforster/poe-queue/commit/1fe4466191132c2da97b61acd71beb24e4b9370a))
* **pricing:** record a price history for each trade search ([#78](https://github.com/simonpforster/poe-queue/issues/78)) ([5f3655f](https://github.com/simonpforster/poe-queue/commit/5f3655fc2e1495956d9dd85bdb99b3f92a930196))
* **tracker:** chart link prices from the tracker's history and report views ([#104](https://github.com/simonpforster/poe-queue/issues/104)) ([66b16a8](https://github.com/simonpforster/poe-queue/commit/66b16a85bacb96b8bd69dc8dd670e48bb9c123fa))
* **tracker:** price 21/20 gems from poe-trade-tracker only ([#103](https://github.com/simonpforster/poe-queue/issues/103)) ([e03690f](https://github.com/simonpforster/poe-queue/commit/e03690f7077498d5d7940c35ee71f4cbcba8537f))
* **tracker:** price trade links from poe-trade-tracker only, with no fallback ([#102](https://github.com/simonpforster/poe-queue/issues/102)) ([8c5c1a8](https://github.com/simonpforster/poe-queue/commit/8c5c1a827daf4d0332aff2ccc6864f218f7d326f))
* **tracker:** take gem names, images and kinds from the tracker and poe2db ([#105](https://github.com/simonpforster/poe-queue/issues/105)) ([0209206](https://github.com/simonpforster/poe-queue/commit/020920694c27db8eaee1c30ed976d244edd86206))
* **ui:** add design tokens and a dark gold palette ([#70](https://github.com/simonpforster/poe-queue/issues/70)) ([9ac68a7](https://github.com/simonpforster/poe-queue/commit/9ac68a7382ce89827e58f816e444d3393436a055))
* **ui:** add items from a search in the top bar and open the group menu in a drawer ([#84](https://github.com/simonpforster/poe-queue/issues/84)) ([e73818b](https://github.com/simonpforster/poe-queue/commit/e73818bf000119ff0993c27834fb5befa2b16bb2))
* **ui:** carry the board's look to the dashboard, price check and the other pages ([#98](https://github.com/simonpforster/poe-queue/issues/98)) ([a2962fc](https://github.com/simonpforster/poe-queue/commit/a2962fc35441c4f18e75a402e83733bd55a975b1))
* **ui:** chart a trade search's price history in the entry card ([#80](https://github.com/simonpforster/poe-queue/issues/80)) ([eb460fc](https://github.com/simonpforster/poe-queue/commit/eb460fcc55982eb8afe08c3d7db00dbd0c3f6410))
* **ui:** fold staging and purchased into rails, add phone tabs and a sticky bar ([#82](https://github.com/simonpforster/poe-queue/issues/82)) ([f5b3637](https://github.com/simonpforster/poe-queue/commit/f5b36371792c98c90bf4957f244edd2e722ccf3a))
* **ui:** mark tiles with notes, a trade link or a craft-or-buy answer, and defer the JS-only styles ([#87](https://github.com/simonpforster/poe-queue/issues/87)) ([ec73d40](https://github.com/simonpforster/poe-queue/commit/ec73d4079a664b5a8fc973b8f9928f211e033e25))
* **ui:** open an entry's card with a tap on touch screens ([#79](https://github.com/simonpforster/poe-queue/issues/79)) ([d1fa3a6](https://github.com/simonpforster/poe-queue/commit/d1fa3a608ec3b31b16b651d3d145c21319d3625a))
* **ui:** show entries as icon tiles with a detail card ([#76](https://github.com/simonpforster/poe-queue/issues/76)) ([52272b4](https://github.com/simonpforster/poe-queue/commit/52272b46bba2d2eff6db4899df44dbe059d0bb04))


### Bug Fixes

* **adapter:** limit v4-mapped clients as their IPv4 address ([#94](https://github.com/simonpforster/poe-queue/issues/94)) ([3be1e84](https://github.com/simonpforster/poe-queue/commit/3be1e847fdfdfd2b1e260c3e7b185bffda9d014a))
* **adapter:** never draw or print a price that is not a sensible number ([#96](https://github.com/simonpforster/poe-queue/issues/96)) ([331f0af](https://github.com/simonpforster/poe-queue/commit/331f0afd6c299fd320b2eafe3670f7e04c1b8506))
* **config:** cap durations, rename DATABASE_URL to DATABASE_PATH, keep the settings reference in step ([#74](https://github.com/simonpforster/poe-queue/issues/74)) ([3513517](https://github.com/simonpforster/poe-queue/commit/3513517a841645cc116bd2604a897d514e732db6))
* **config:** group settings, report every invalid one and fail on bad values ([#69](https://github.com/simonpforster/poe-queue/issues/69)) ([2b6a134](https://github.com/simonpforster/poe-queue/commit/2b6a13423c55784ecee8b25043dfc47416b14755))
* **config:** open the database from its path, not a built url ([#75](https://github.com/simonpforster/poe-queue/issues/75)) ([081aeb5](https://github.com/simonpforster/poe-queue/commit/081aeb5484ad2c24e92260b8986eaa815b767804))
* **gems:** read poe2db and RePoE data in linear time and skip bad entries ([#119](https://github.com/simonpforster/poe-queue/issues/119)) ([4173771](https://github.com/simonpforster/poe-queue/commit/41737717623f45e889e7e4648355509e7e20eb6a))
* **prices:** fill catalogue ids at startup after the upgrade ([#111](https://github.com/simonpforster/poe-queue/issues/111)) ([bc59850](https://github.com/simonpforster/poe-queue/commit/bc5985029242fb35fca94d25dfa96c315d872b10))
* **prices:** keep late views, drop unrequested prices and bound price changes ([#117](https://github.com/simonpforster/poe-queue/issues/117)) ([ea139a0](https://github.com/simonpforster/poe-queue/commit/ea139a023e8e1831a22dddbe4f23af03dedb5841))
* **pricing:** keep the image of an entry bought right after its search ([#95](https://github.com/simonpforster/poe-queue/issues/95)) ([87f74c1](https://github.com/simonpforster/poe-queue/commit/87f74c1d2bd6175ebe69df4c9d83951e83ade056))
* **tracker:** skip bad items, cap answers and clean error details ([#118](https://github.com/simonpforster/poe-queue/issues/118)) ([224b4ad](https://github.com/simonpforster/poe-queue/commit/224b4ad1de2dfebc08b3239a2779f1865f385bfe))
* **ui:** swap and fire fx:swapped even when a view transition aborts ([#91](https://github.com/simonpforster/poe-queue/issues/91)) ([182ec69](https://github.com/simonpforster/poe-queue/commit/182ec6997792cce587692a4b73ec26cf5b6ae70c))


### Performance Improvements

* **pricing:** refresh only the leagues in use ([#126](https://github.com/simonpforster/poe-queue/issues/126)) ([e8e2eb4](https://github.com/simonpforster/poe-queue/commit/e8e2eb45737b64773758e4deda992d2c12ccdb7c))


### Miscellaneous Chores

* **tracker:** drop poe-queue's own price history tables and the last trade-site leftovers ([#106](https://github.com/simonpforster/poe-queue/issues/106)) ([408fbe4](https://github.com/simonpforster/poe-queue/commit/408fbe4acd07400f275c0941f466807c3d6e71e3))

## [0.2.0](https://github.com/simonpforster/poe-queue/compare/v0.1.0...v0.2.0) (2026-12-22)


### Features

* **trade:** refresh the oldest trade prices first, through the queue ([#68](https://github.com/simonpforster/poe-queue/issues/68)) ([79641b1](https://github.com/simonpforster/poe-queue/commit/79641b1fb9e646728d522640b55479561fe01be9))
* **trade:** send trade requests through one fifo queue ([#66](https://github.com/simonpforster/poe-queue/issues/66)) ([263b85f](https://github.com/simonpforster/poe-queue/commit/263b85f794700c9db281d09b90271708fd860a56))
* **trade:** serve people's trade requests ahead of the refresh ([#67](https://github.com/simonpforster/poe-queue/issues/67)) ([351d7e9](https://github.com/simonpforster/poe-queue/commit/351d7e9d7015aed4f4bb84f6e26bbb359dae87c2))
* **trade:** space requests to stay inside the advertised rate limits ([#64](https://github.com/simonpforster/poe-queue/issues/64)) ([2d6df19](https://github.com/simonpforster/poe-queue/commit/2d6df195d8c34034be46496f7452fb59ae78a1c7))
