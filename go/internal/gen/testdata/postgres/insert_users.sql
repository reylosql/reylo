insert into users :users::rows(email text not null, name text not null, bio text, avatar bytea, role? user_role not null, tags? text[] not null, created_at? timestamptz not null)
returning id
