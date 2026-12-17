-- Two int keys that are one real: real holds integers exactly up to 2^24, and rounds 16777217 to
-- 16777216, -16777217 to -16777216, and 2147483646 and 2147483647 both to 2147483648.
create table pos (
  k int not null primary key check (k in (16777216, 16777217)),
  counter int not null default 0
);
create table neg (
  id int identity(1, 1) not null primary key,
  k int not null check (k in (-16777216, -16777217)),
  constraint neg_k unique (k)
);
create table edge (
  id int identity(1, 1) not null primary key,
  k int not null check (k in (2147483646, 2147483647)),
  constraint edge_k unique (k)
);
-- A real holds every smallint.
create table small (
  k smallint not null primary key check (k in (32766, 32767))
);
