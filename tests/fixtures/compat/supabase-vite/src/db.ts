const { data } = await supabase.from('todos').select('*');
await supabase.rpc('add_points', { n: 1 });
await supabase.auth.signInWithPassword({ email, password });
await supabase.storage.from('avatars').upload(path, file);
supabase.channel('room1').on('broadcast', cb).subscribe();
await supabase.functions.invoke('hello');
