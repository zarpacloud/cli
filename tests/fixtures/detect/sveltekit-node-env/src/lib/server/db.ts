import {
  DATABASE_URL,
  SESSION_SECRET as secret
} from '$env/static/private';
import { PUBLIC_SITE_URL } from '$env/static/public';
export const x = [DATABASE_URL, secret, PUBLIC_SITE_URL];
