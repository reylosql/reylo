insert into users :users::rows(email text not null, name text not null, bio text, role? text not null, avatar blob) returning id, role
