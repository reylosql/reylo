-- The demo's schema on ClickHouse, made anew in the database DATABASE_URL names.
drop table if exists orders;
drop table if exists users;
create table users (
  id UInt64,
  name String,
  email Nullable(String),
  role Enum8('admin' = 1, 'member' = 2) default 'member',
  tags Array(LowCardinality(String)),
  active Bool,
  token UUID,
  ip IPv4,
  host Nullable(IPv6),
  country FixedString(2),
  born Nullable(Date32),
  created_at DateTime64(3, 'UTC'),
  seen_at Nullable(DateTime('America/New_York'))
) engine = MergeTree order by id;
create table orders (
  id UInt64,
  user_id UInt64,
  total Decimal(12, 2),
  score Float64,
  ratio Float32,
  huge UInt256,
  wide Int128,
  placed_at DateTime64(9, 'UTC'),
  items Array(Tuple(sku String, quantity UInt32, note Nullable(String))),
  attributes Map(String, String),
  spot Point,
  either Variant(String, UInt64)
) engine = MergeTree order by (user_id, id);
insert into users values (1, 'Ada 😀', 'ada@example.com', 'admin', ['a', 'b''c'], true, '6f9619ff-8b86-d011-b42d-00c04fc964ff', '203.0.113.7', '2001:db8::1', 'GB', '1815-12-10', '2026-10-20 10:00:00.123', '2026-10-20 06:00:00');
insert into users (id, name, country, created_at) values (2, 'Bob', 'US', '2026-10-21 00:00:00');
insert into orders values (1, 1, 1234567890.12, 0.9073038322028689, 0.1, 115792089237316195423570985008687907853269984665640564039457584007913129639935, -170141183460469231731687303715884105728, '1969-12-31 23:59:59.999999999', [('A1', 2, null), ('B2', 1, 'it''s')], map('color', 'red', 'color', 'blue'), (1.5, -2.5), 7::UInt64), (2, 1, 0.05, 0, 0, 0, 0, '2026-10-20 00:00:00', [], map(), (0, 0), 'x');
