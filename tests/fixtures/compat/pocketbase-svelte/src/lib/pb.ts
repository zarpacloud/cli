import PocketBase from 'pocketbase';
export const pb = new PocketBase('http://127.0.0.1:8090');
export const login = (e: string, p: string) => pb.collection('users').authWithPassword(e, p);
export const otp = (e: string) => pb.collection('users').requestOTP(e);
export const me = () => pb.authStore.record;
