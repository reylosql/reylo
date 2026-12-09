insert into users :users::rows(email text not null, name text not null, bio text, avatar bytea)
returning id
