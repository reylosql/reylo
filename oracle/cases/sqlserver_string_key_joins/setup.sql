-- A unique string key equals one value at most of another table's column of its encoding and its
-- collation, padded to its length or not: a comparison and an index both ignore trailing spaces, and a
-- binary string's trailing zeros. Under another collation, or converted to nvarchar, two keys may be
-- equal.
create table k (
  id int not null primary key,
  raw varbinary(8) null,
  fixed binary(2) not null constraint k_fixed unique,
  guid uniqueidentifier not null constraint k_guid unique,
  code varchar(10) collate Latin1_General_CI_AS not null constraint k_code unique,
  exact varchar(10) collate Latin1_General_100_BIN2 not null constraint k_exact unique,
  tag char(4) collate Latin1_General_CI_AS not null constraint k_tag unique,
  wide nvarchar(10) collate Latin1_General_CI_AS not null constraint k_wide unique
);
create unique index k_raw on k (raw) where raw is not null;
create unique index k_all_raw on k (raw);
insert into k (id, raw, fixed, guid, code, exact, tag, wide) values
  (1, 0x61, 0x61, '00000000-0000-0000-0000-000000000001', 'a', 'a', 'a', N'a'),
  (2, 0x6101, 0x6101, '00000000-0000-0000-0000-000000000002', 'b', 'A', 'b', N'b'),
  (3, null, 0x62, '00000000-0000-0000-0000-000000000003', 'c', 'b', 'c', N'c');
create table v (
  id int not null primary key,
  raw varbinary(20) not null,
  fixed binary(4) not null,
  guid uniqueidentifier not null,
  code varchar(40) collate Latin1_General_CI_AS not null,
  tag char(10) collate Latin1_General_CI_AS not null,
  wide nvarchar(40) collate Latin1_General_CI_AS not null,
  thin nchar(10) collate Latin1_General_CI_AS not null
);
insert into v (id, raw, fixed, guid, code, tag, wide, thin) values
  (1, 0x61, 0x61, '00000000-0000-0000-0000-000000000001', 'a', 'a', N'a', N'a'),
  (2, 0x6100, 0x6101, '00000000-0000-0000-0000-000000000002', 'a ', 'A', N'A ', N'b');
