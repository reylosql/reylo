create table users (
  id integer primary key,
  name text not null,
  nickname text,
  score real not null default 0,
  active boolean not null default 1,
  visits bigint not null default 0,
  avatar blob
);
create table posts (
  id integer primary key,
  author_id integer not null references users (id),
  title text not null
);
create table events (
  id integer primary key,
  day date not null,
  starts time not null,
  created_at datetime not null,
  at timestamptz not null,
  ends timestamp
);
create table sessions (
  id uuid primary key not null check (typeof(id) = 'blob'),
  legacy_id uuid not null,
  seen_at timestamptz not null check (typeof(seen_at) = 'text')
);
create table links (
  id blob primary key not null,
  legacy_id text not null,
  parent_id blob
);
insert into users (id, name, nickname, score, active, visits, avatar) values (1, 'ada', null, 9.5, 1, 12, x'00ff'), (2, 'bob', 'bobby', 3.25, 0, 3, null);
insert into posts (author_id, title) values (1, 'hello'), (1, 'again');
insert into events values (1, '2026-12-20', '17:37:47.5', '2026-12-20 17:37:47', '2026-12-20T18:37:47+01:00', null), (2, '2026-12-21', '09:00', '2026-12-21T09:00:00Z', '2026-12-21 09:00:00', 1797843600);
-- A table whose columns another database holds in another order.
create table contacts (id integer primary key, given text not null, family text not null);
