create table todos (id bigint primary key);
alter table todos enable row level security;
create policy "own" on todos for select using (auth.uid() = user_id);
