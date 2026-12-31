insert into posts :posts::rows(user_id bigint not null, title text not null, status text not null, published_at timestamptz) returning status
