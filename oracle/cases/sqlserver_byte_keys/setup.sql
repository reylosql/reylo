create table tokens (
  id int identity(1, 1) not null primary key,
  hash binary(32) not null constraint tokens_hash unique,
  raw varbinary(16) null constraint tokens_raw unique,
  guid uniqueidentifier not null constraint tokens_guid unique,
  code varchar(10) not null check (code in ('1', '01', '+1', ' 1', '001', '0001')) constraint tokens_code unique
);
insert into tokens (hash, raw, guid, code) values
  (hashbytes('SHA2_256', 'a'), 0x01, '01234567-89ab-cdef-0123-456789abcdef', '1'),
  (hashbytes('SHA2_256', 'b'), 0x02, 'ffffffff-89ab-cdef-0123-456789abcdef', '01'),
  (hashbytes('SHA2_256', 'c'), null, '00000000-89ab-cdef-0123-456789abcdef', '+1');
