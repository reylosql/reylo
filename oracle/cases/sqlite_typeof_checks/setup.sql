-- A CHECK of a column's typeof() is the one way a table that is not STRICT keeps a column whose
-- declared type SQLite gives no meaning (NUMERIC affinity) to one storage class: a read of the column
-- and a parameter beside it are of that class, under the declared name. A UUID with no hyphens may be
-- all digits, which the affinity makes a number before the CHECK is tested.
create table jobs (
  id uuid primary key not null check (typeof(id) = 'blob' and length(id) <> 7),
  parent uuid check (parent is null or typeof(parent) = 'blob'),
  run_at timestamptz not null check (typeof(run_at) = 'text'),
  price numeric check ('integer' = typeof(price) or price is null),
  done boolean not null check (typeof(done) = 'integer'),
  loose uuid,
  either uuid check (typeof(either) = 'blob' or typeof(either) = 'text')
);
insert into jobs values
  (x'0123456789abcdef0123456789abcdef', null, '2026-12-24T09:00:00+00:00', 3, 1, 'a', x'01'),
  (x'ffffffffffffffffffffffffffffffff', x'0123456789abcdef0123456789abcdef', '2026-12-24 10:00:00', null, 0, 1.5, 'b');
create table runs (id integer primary key, job uuid);
insert into runs values (1, x'0123456789abcdef0123456789abcdef'), (2, 'job'), (3, 12);
create view recent as select id, max(run_at) as at from jobs group by id;
-- Numbers a CHECK keeps to one class, at the ends of an integer's range and past a real's whole numbers.
create table amounts (id integer primary key, whole decimal(10, 2) check (typeof(whole) = 'integer'), part money check (typeof(part) = 'real'), note currency check (typeof(note) = 'text'));
insert into amounts values (1, 9223372036854775807, 0.5, 'a'), (2, -9223372036854775807, 1e300, '1x'), (3, 0, -2.25, '');
-- Columns a CHECK keeps to one class beside others of the same affinity that none does, or that one
-- keeps to another class: where a value may be either's, it is what the tables declare.
create table stays (
  id integer primary key,
  began timestamptz not null check (typeof(began) = 'text'),
  ended datetime,
  day date not null,
  price numeric not null check (typeof(price) = 'integer'),
  cost money,
  guest uuid not null check (typeof(guest) = 'blob'),
  room guid not null check (typeof(room) = 'blob'),
  ref guid,
  nights decimal not null check (typeof(nights) = 'integer'),
  raw blob
);
insert into stays values
  (1, '2026-12-24T09:00:00+00:00', 1797843600, '2026-12-24', 5, 1.5, x'0123456789abcdef0123456789abcdef', x'0a0b0c0d', 'r-1', 5, x'0123456789abcdef0123456789abcdef'),
  (2, '2026-12-25 10:00:00', '2026-12-26', 20261225, 7, 'free', x'ffffffffffffffffffffffffffffffff', x'', x'0123456789abcdef0123456789abcdef', 9007199254740993, null),
  (3, 'soon', null, 'day', -3, null, x'00', x'01', 12, 0, x'0a0b0c0d');
