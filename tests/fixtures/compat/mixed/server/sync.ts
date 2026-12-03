const rows = await tablesDB.listRows({ databaseId: 'main', tableId: 'x' });
const { data } = await supabase.from('legacy').select('*');
