-- A key compared with a built-in that returns a binary string, over fixed values: MySQL compares the
-- two under the key's own collation, whatever the argument is cast to, so one row at most is equal.
-- Text keys hold values their own collation tells apart and a wider one doesn't.
create table sessions (id binary(16) primary key, ip varbinary(16) not null unique, token binary(32) not null unique, sealed varbinary(64) unique);
insert into sessions values
  (uuid_to_bin('01234567-89ab-cdef-0123-456789abcdef'), inet6_aton('10.0.0.1'), unhex(sha2('a', 256)), aes_encrypt('a', 'k')),
  (uuid_to_bin('01234567-89ab-cdef-0123-456789abcdef', 1), inet6_aton('::ffff:10.0.0.1'), unhex(sha2('A', 256)), aes_encrypt('A', 'k')),
  (uuid_to_bin(md5('a')), inet6_aton('10.0.0.2'), unhex(sha2('c', 256)), compress('b')),
  (uuid_to_bin(md5('a'), 1), inet6_aton('10.0.0.3'), unhex(sha2('d', 256)), compress('c')),
  (unhex('00000000000000000000000000000061'), inet6_aton('::1'), unhex(sha2('b', 256)), compress('a')),
  (unhex('61000000000000000000000000000000'), unhex('61'), unhex(sha2('', 256)), null);
create table words (id int primary key, ci varchar(20) collate utf8mb4_0900_ai_ci unique, pad varchar(20) collate utf8mb4_general_ci unique, bin varchar(20) collate utf8mb4_bin unique, l1 varchar(10) character set latin1 collate latin1_bin unique, mb3 varchar(10) character set utf8mb3 collate utf8mb3_bin unique, at6 datetime(6) unique, n bigint unique);
insert into words values (1, 'a', 'a', 'a', 'a', 'a', '2020-01-01 00:00:00.000001', 1), (2, 'b', 'b', 'A', 'A', 'A', '2020-01-01 00:00:00.000002', 9007199254740992), (3, 'é', 'c ', 'b', 'b', 'b', '2020-01-01 00:00:00.000003', 9007199254740993);
create table members (org binary(16) not null, person binary(16) not null, role varchar(10) not null, primary key (org, person));
insert into members values (uuid_to_bin(md5('a')), uuid_to_bin(md5('a')), 'a'), (uuid_to_bin(md5('a')), uuid_to_bin(md5('A')), 'b'), (unhex('61000000000000000000000000000000'), unhex('62000000000000000000000000000000'), 'a'), (unhex('61000000000000000000000000000000'), unhex('63000000000000000000000000000000'), 'b');
