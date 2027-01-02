-- The schema of the docs site's examples, with the rows the demo reads.
create type user_role as enum ('admin', 'member');
create table users (id serial primary key, name text not null, email text unique, role user_role not null default 'member', tags text[] not null default '{}', created_at timestamptz not null default now());
create table posts (id serial primary key, user_id int not null references users (id), title text not null, body text, published_at timestamptz, status text not null default 'draft' check (status in ('draft', 'published')));
create table comments (id serial primary key, post_id int not null references posts (id), body text not null);
create table grids (id serial primary key, cells int[] not null);
insert into grids (cells) values ('{{1,2},{3,null}}');
create type sheet as (cells int[]);
create table clicks (id serial primary key, point jsonb not null);
create table sessions (id bytea primary key, user_name text not null);
insert into sessions values ('\x019a6b2c3d4e7f809a1b2c3d4e5f6071', 'ada');
insert into users (id, name, email, role) values (1, 'ada', 'ada@example.com', 'admin'), (2, 'bob', null, 'member');
insert into posts (user_id, title, published_at) values (1, 'hello', now()), (1, 'again', null);
