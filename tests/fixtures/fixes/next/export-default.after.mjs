// https://nextjs.org/docs/app/api-reference/config/next-config-js
export default {
    output: 'standalone',
    images: { remotePatterns: [{ hostname: "cdn.example.com" }] },
};
