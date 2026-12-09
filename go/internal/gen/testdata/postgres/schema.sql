create type user_role as enum ('admin', 'member');
create table users (
  id bigint generated always as identity primary key,
  email text not null unique,
  name text not null,
  bio text,
  role user_role not null default 'member',
  created_at timestamptz not null default now(),
  avatar bytea,
  tags text[] not null default '{new}'
);
comment on column users.bio is 'Shown on the profile page';
create table posts (
  id bigint generated always as identity primary key,
  user_id bigint not null references users(id),
  title text not null,
  status text not null check (status in ('draft', 'published')),
  tags text[] not null default '{}',
  score real,
  published_at timestamptz
);
