insert into users :users::rows(email text not null, name text not null, bio text, role? user_role not null) returning id, role
