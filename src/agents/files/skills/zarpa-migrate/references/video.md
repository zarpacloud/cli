# Video

The Zarpa videos API (`/v1/videos`): a file in Storage becomes a video; renditions encode it per profile (H.264) into HLS, DASH or CMAF; any standard player (hls.js, Shaka, AVPlayer, ExoPlayer) plays the master manifest. Create videos and renditions from a server with a secret key over HTTP (below) or with `zarpa videos`; for players use the `videos` helpers of `@zarpa/sdk` (`playerUrl`, `embedHtml`, `attachJwt`). Video must be enabled on the plan ([limits](limits-and-plans.md)); otherwise creating answers `403`.

## Flow

```ts
import { ID } from '@zarpa/sdk/server';
const api = 'https://api.zarpa.run/v1';
const headers = { 'X-Zarpa-Project': projectId, 'X-Zarpa-Key': process.env.SERVER_API_KEY!, 'Content-Type': 'application/json' }; // key with videos.write
const post = (path: string, body: unknown) => fetch(api + path, { method: 'POST', headers, body: JSON.stringify(body) }).then((r) => r.json());
const v = await post('/videos', { videoId: ID.unique(), bucketId: 'raw', fileId, name: 'Intro', permissions: ['read("users")'] });
await post(`/videos/${v.$id}/renditions`, { profileId: '720p', output: 'cmaf' });
const r = await fetch(`${api}/videos/${v.$id}/renditions`, { headers }).then((res) => res.json()); // status, progress 0-100
```

1. Upload the source to a bucket ([files](files.md)); the caller must be able to read it, and it must be video or audio.
2. Creating the video probes it (duration, codecs) and builds the scrubbing timeline.
3. Profiles: `project.listVideoProfiles`, `createVideoProfile` (name, size, bitrates). Rendition creates need a key or the console, never a user session; one per profile and output.
4. Captions: `createCaption` from an SRT or WebVTT file in a bucket, with an ISO 639-2 language code (`spa`, `eng`); text tracks embedded in the source can be extracted.
5. Play: the master URL `/v1/videos/<id>/outputs/hls/master.m3u8` (also `dash/master.mpd`, `cmaf/master.m3u8`, `cmaf/master.mpd`). The timeline is `/v1/videos/<id>/timeline` (WebVTT with sprite sheets).

## From the terminal

```sh
zarpa videos create media/intro-mp4 --profiles 360p,720p   # video from a stored file, renditions queued
zarpa videos renditions <id> [--add 1080p]                  # one line each: 720p cmaf ready 4.2MB
zarpa videos captions add <id> es.vtt --lang spa
zarpa videos player <id> --player-host <host> [--jwt]       # hosted player address; the JWT goes after #
zarpa videos delete <id> [--yes]
```

Every project starts with the `360p`, `720p` and `1080p` profiles; other presets (`480p`, `1440p`, `2160p`) are created in the console, and the CLI's error gives their exact numbers. Agent keys never change profiles.

## Who may play

A video has its own `$permissions`, independent of its source file: a video readable by `any` plays publicly even if the file is private. Private videos: the player fetches the master with the user's session or `X-Zarpa-JWT` (`X-Appwrite-JWT` also works); child URLs then carry a short-lived playback grant, so the JWT never goes into segment URLs. A request from a browser origin that is not a platform of the project may only play public videos.

## Events

Functions can run on `videos.<videoId>.create|update|delete`, `videos.<videoId>.renditions.<id>.<action>`, `videos.<videoId>.captions.<id>.<action>` and `videos.<videoId>.timelines.update` ([functions](functions.md)). A common pattern: a function on `buckets.<bucket>.files.*.create` creates the video and its renditions with a `videos.write` key. Realtime channels for videos do not deliver events yet: poll `getRendition`.

## Costs and limits

In your own player (hls.js, video.js, Shaka): a `403` on a manifest or segment is a stop (a plan limit, or an origin that may not play it): stop loading and show a message, never retry; with hls.js return `false` from `fragLoadPolicy.default.errorRetry.shouldRetry` for status 403. A `429` means wait `Retry-After` and retry.

- Encoding is billed in weighted minutes (higher resolutions weigh more); a rendition that fails is not billed. Playback bytes count as traffic, renditions and captions as file storage.
- Plan limits: number of videos, source size and duration, highest resolution, concurrent encodes, encode minutes per month.
- Deleting a source file does not delete its video: renditions keep playing, new renditions fail.
- A rendition or caption cannot be deleted while it is being encoded (`409`).
