# @scale.digital/astro-bun

## astro-bun 0.2.0

### Available on

| Packages |
| :--- |
| [![npm](https://img.shields.io/badge/npm-0.2.0-CB3837?logo=npm&logoColor=white)](https://www.npmjs.com/package/%40scale.digital/astro-bun/v/0.2.0) |

### Contributors

[@SchahinRohani](https://github.com/SchahinRohani) · **18 commits**

### Changes

#### 💥 Breaking Changes

- require Astro 7 and Bun 1.4.5 by [@SchahinRohani](https://github.com/SchahinRohani) ([585c7b7](https://github.com/ScaliirDigital/root/commit/585c7b7825a9a0d4a363d53034d77f9d48947b8e))

#### ✨ Features

- support trusted proxies by [@SchahinRohani](https://github.com/SchahinRohani) ([ab454e8](https://github.com/ScaliirDigital/root/commit/ab454e841bffb9975b11130769e429d108c7caea))
- configure request body limit and idle timeout by [@SchahinRohani](https://github.com/SchahinRohani) ([e0ad107](https://github.com/ScaliirDigital/root/commit/e0ad107b98451856ccfe7415244a885a12661649))

#### 🐛 Fixes

- avoid duplicate content-type header by [@SchahinRohani](https://github.com/SchahinRohani) ([50e7e4a](https://github.com/ScaliirDigital/root/commit/50e7e4a6e6e74688abe2db7f84aed74cef83ad47))
- start built server in astro preview by [@SchahinRohani](https://github.com/SchahinRohani) ([51d9f49](https://github.com/ScaliirDigital/root/commit/51d9f492ecd5a1aa63105f549a466e96bf37e9a0))
- keep server running after failed render by [@SchahinRohani](https://github.com/SchahinRohani) ([55e1241](https://github.com/ScaliirDigital/root/commit/55e124189e9b197db7e387475ff4751779a73390))
- serve prerendered error pages by [@SchahinRohani](https://github.com/SchahinRohani) ([563d987](https://github.com/ScaliirDigital/root/commit/563d987f559ca2861f3aafec4bab056b29bcfea0))
- support special characters in project path by [@SchahinRohani](https://github.com/SchahinRohani) ([17b8955](https://github.com/ScaliirDigital/root/commit/17b8955193fa8b6cc4c81c5e4afae61be929e735))
- cache pages by query and limit disk size by [@SchahinRohani](https://github.com/SchahinRohani) ([bc426bf](https://github.com/ScaliirDigital/root/commit/bc426bf4e4e67051637257f9acf1758f65a8bb40))
- isolate cached pages by origin by [@SchahinRohani](https://github.com/SchahinRohani) ([0cf3f18](https://github.com/ScaliirDigital/root/commit/0cf3f18d7ff4d813d8e54fe865d4b290c7875d78))
- keep serving when cache directory fails by [@SchahinRohani](https://github.com/SchahinRohani) ([25a8046](https://github.com/ScaliirDigital/root/commit/25a8046eb88b59bd15b45ab303eca557567094fb))
- serve static paths with base and trailing slash by [@SchahinRohani](https://github.com/SchahinRohani) ([3e22b95](https://github.com/ScaliirDigital/root/commit/3e22b95e5700e313378a167a5f7dbe53dd0c1e86))
- skip cache for responses with cookies by [@SchahinRohani](https://github.com/SchahinRohani) ([37d2faf](https://github.com/ScaliirDigital/root/commit/37d2faf0a7cd8bf776545faa13adf6bd9a5b4bbb))
- accept all Astro 7 versions by [@SchahinRohani](https://github.com/SchahinRohani) ([f727917](https://github.com/ScaliirDigital/root/commit/f727917db8d511cc1115afe9adc0e1edca6f8d2f))

#### 📚 Documentation

- correct cache option defaults by [@SchahinRohani](https://github.com/SchahinRohani) ([9ca564c](https://github.com/ScaliirDigital/root/commit/9ca564cd12b86fa1c93cd813dd909723af009031))
- improve package description and keywords by [@SchahinRohani](https://github.com/SchahinRohani) ([c05ff4b](https://github.com/ScaliirDigital/root/commit/c05ff4b758efebe406dbeaebe1e3ef2a9e8b95d4))

#### 🧪 Tests

- reorganize test suite by [@SchahinRohani](https://github.com/SchahinRohani) ([49fa2a1](https://github.com/ScaliirDigital/root/commit/49fa2a1ef10e3ba97b6c8c18ae9456c6493dbab4))
- sort directory listing by [@SchahinRohani](https://github.com/SchahinRohani) ([9604911](https://github.com/ScaliirDigital/root/commit/9604911e429bf86fe99c81590c6126c1b3c20dc0))

## astro-bun 0.1.3

### Available on

| Packages |
| :--- |
| [![npm](https://img.shields.io/badge/npm-0.1.3-CB3837?logo=npm&logoColor=white)](https://www.npmjs.com/package/%40scale.digital/astro-bun/v/0.1.3) |

### Contributors

[@SchahinRohani](https://github.com/SchahinRohani) · **1 commit**

### Changes

#### 🐛 Fixes

- keep static serving inside client directory by [@SchahinRohani](https://github.com/SchahinRohani) ([cbd6d37](https://github.com/ScaliirDigital/root/commit/cbd6d37c911b3f78a170622d332be84b4c5e725c))

## 0.1.2

### Patch Changes

- [#55](https://github.com/ScaliirDigital/root/pull/55) [`1630831`](https://github.com/ScaliirDigital/root/commit/16308317c7d5150616ec6b50ee1b61572adee378) Thanks [@SchahinRohani](https://github.com/SchahinRohani)! - Support `Astro.clientAddress` using Bun's direct connection IP across SSR and cache rendering paths.

## 0.1.1

### Patch Changes

- [#44](https://github.com/ScaliirDigital/root/pull/44) [`35a8fb1`](https://github.com/ScaliirDigital/root/commit/35a8fb11c606161842988d89d161d4d8f7b8ef0b) Thanks [@SchahinRohani](https://github.com/SchahinRohani)! - Support Astro 6.3+: use `app.adapterLogger` getter, bump peer to `^6.3.0`.

## 0.1.0

### Minor Changes

- [#10](https://github.com/ScaliirDigital/root/pull/10) [`aaeed7e`](https://github.com/ScaliirDigital/root/commit/aaeed7e61f5815325179ef5a73445b78fe6305b7) Thanks [@SchahinRohani](https://github.com/SchahinRohani)! - Initial release of the Bun-native Astro 6 adapter

## 0.1.0-rc.0

### Minor Changes

- [#10](https://github.com/ScaliirDigital/root/pull/10) [`aaeed7e`](https://github.com/ScaliirDigital/root/commit/aaeed7e61f5815325179ef5a73445b78fe6305b7) Thanks [@SchahinRohani](https://github.com/SchahinRohani)! - Initial release of the Bun-native Astro 6 adapter
