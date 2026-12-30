create table profiles (
  "姓名" text not null,
  "-" text not null
) strict;
create table visits (
  id integer primary key,
  day date check (day is null or typeof(day) = 'text'),
  token uuid check (token is null or typeof(token) = 'blob')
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
-- Not STRICT, as most tables are: a declared type says what a column is meant to hold.
create table orders (
  id integer primary key,
  user_id bigint not null,
  code varchar(20) not null,
  quantity int,
  total double not null,
  paid boolean not null default false,
  gift bool,
  label blob,
  ref uuid not null,
  placed_on date not null,
  shipped_at datetime,
  updated_at timestamptz,
  price numeric
);
create table files (
  id integer primary key,
  body blob not null default x'00',
  size real not null default 1.5
) strict;
