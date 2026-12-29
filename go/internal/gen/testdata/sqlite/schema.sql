create table profiles (
  "姓名" text not null,
  "-" text not null
) strict;
create table visits (
  id integer primary key,
  day date check (day is null or typeof(day) = 'text')
);
create table users (
  id integer primary key,
  email text not null unique,
  name text not null,
  bio text,
  role text not null default 'member' check (role in ('admin', 'member')),
  score real,
  active integer not null default 1 check (active in (0, 1)),
  avatar blob,
  created_at text not null default (datetime('now')),
  prefs text check (json_valid(prefs))
) strict;
create table posts (
  id integer primary key,
  user_id integer not null references users (id),
  title text not null,
  body text not null
) strict;
