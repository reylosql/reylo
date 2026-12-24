create table users (id integer primary key, email text not null);
create table posts (id integer primary key, body text, user_id integer references users(id));
