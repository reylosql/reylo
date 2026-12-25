-- A unique string key equals one value at most of another table's column where the two are of the
-- key's own collation, or where either is a binary string, which MySQL compares byte for byte. Each
-- other pair below finds two keys: `utf8mb4_bin` ignores the trailing space `utf8mb4_0900_ai_ci`
-- counts, a latin1 key converts to utf8mb4 and its collation, and an index on a prefix holds apart
-- two texts its collation finds equal. MySQL returns both where it reads no index (`_scan`).
create table k (
  id int primary key,
  raw varbinary(8) unique,
  fixed binary(2) unique,
  data blob,
  ci varchar(20) collate utf8mb4_0900_ai_ci unique,
  c char(5) collate utf8mb4_0900_ai_ci unique,
  pad varchar(20) collate utf8mb4_general_ci unique,
  bin varchar(20) collate utf8mb4_bin unique,
  latin varchar(20) character set latin1 collate latin1_bin unique,
  part varchar(20) collate utf8mb4_0900_ai_ci,
  kind enum('a', 'b') unique,
  note varchar(20) collate utf8mb4_0900_ai_ci,
  unique key k_data (data(4)),
  unique key k_part (part(1))
);
insert into k values
  (1, 'a', 'a', 'a', 'a', 'a', 'a', 'a', 'a', 'aeb', 'a', 'a'),
  (2, 'a ', 'a ', 'a ', 'a ', 'b', 'b', 'A', 'A', 'æb', 'b', 'a'),
  (3, 'A', 'A', 'A', 'b', 'c', 'c', 'b', 'b', 'c', null, 'b'),
  (4, unhex('6100'), 'b', 'b', 'c', 'd', 'd', 'c', 'c', 'd', null, 'b');
create table v (
  id int primary key,
  raw varbinary(20) not null,
  fixed binary(2) not null,
  data blob not null,
  ci varchar(40) collate utf8mb4_0900_ai_ci not null,
  c char(10) collate utf8mb4_0900_ai_ci not null,
  body text collate utf8mb4_0900_ai_ci not null,
  pad varchar(40) collate utf8mb4_general_ci not null,
  bin varchar(40) collate utf8mb4_bin not null,
  latin varchar(40) character set latin1 collate latin1_bin not null,
  kind enum('a', 'b') not null,
  note varchar(20) not null
);
insert into v values (1, 'a', 'a', 'a', 'a', 'a', 'a', 'a', 'a', 'a', 'a', 'x'), (2, 'a ', 'a ', 'a ', 'A', 'A', 'A', 'A', 'A', 'A', 'b', 'x'), (3, 'aeb', 'b', 'b', 'aeb', 'aeb', 'b', 'b', 'b', 'b', 'a', 'y');
create table members (org binary(2) not null, person varchar(20) collate utf8mb4_0900_ai_ci not null, role varchar(10) not null, primary key (org, person));
insert into members values ('a', 'a', 'x'), ('a', 'a ', 'y'), ('a', 'b', 'x'), ('a ', 'a', 'z');
-- MySQL sorts a text under a PAD SPACE collation by its first 1024 bytes to group it, so one longer
-- text comes back as two groups.
create table hits (id int primary key, padded varchar(1100) collate utf8mb4_general_ci not null, whole varchar(1100) collate utf8mb4_0900_ai_ci not null, data varbinary(1100) not null, n int not null);
insert into hits select n, concat(repeat('x', 1050), n % 2), concat(repeat('x', 1050), n % 2), concat(repeat('x', 1050), n % 2), n from (values row(1), row(2), row(3), row(4)) t (n);
create view words as select id, ci as word from k;
