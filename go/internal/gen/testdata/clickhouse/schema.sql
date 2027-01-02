create table users (
  id UInt64,
  email String,
  name String comment 'Shown on the profile page',
  bio Nullable(String),
  role Enum8('admin' = 1, 'member' = 2) default 'member',
  tags Array(LowCardinality(String)),
  balance Decimal(12, 2),
  score Nullable(Float64),
  ratio Float32,
  active Bool,
  uid UUID,
  ip IPv4,
  host Nullable(IPv6),
  born Nullable(Date32),
  joined Date,
  created_at DateTime64(3, 'UTC'),
  seen_at Nullable(DateTime('America/New_York')),
  code FixedString(4),
  attributes Map(String, String),
  tiny Int8,
  small UInt16,
  huge UInt256,
  wide Nullable(Int128)
) engine = MergeTree order by id;
create table orders (
  id UInt64,
  user_id UInt64,
  total Decimal(20, 4),
  placed_at DateTime64(6, 'UTC'),
  status Enum16('paid' = 1, 'refunded, once' = 300),
  items Array(Tuple(sku String, quantity UInt32, note Nullable(String))),
  lines Nested(sku String, price Decimal(10, 2)),
  spot Point,
  extra Tuple(UInt8, String),
  either Variant(UInt64, String)
) engine = MergeTree order by (user_id, id) settings allow_experimental_variant_type = 1;
create view ten_billion as select number from numbers(10000000000);
create table flows (id UInt64, hosts Map(String, IPv4), net Nested(name String, bytes UInt64), at Nested(time String)) engine = MergeTree order by id;
