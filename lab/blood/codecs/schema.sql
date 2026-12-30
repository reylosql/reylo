create extension if not exists vector;
create table readings (id uuid primary key, day date not null, clock time not null, civil timestamp not null, at timestamptz not null, total numeric not null, price numeric(10, 2), meta jsonb not null, embedding vector(3) not null, span interval not null, host inet not null, net cidr not null);
create table notes (id integer primary key, meta jsonb not null);
