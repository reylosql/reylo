-- An enforced CHECK narrows no column on MySQL, which lets a row in that breaks one: ALTER TABLE …
-- EXCHANGE PARTITION swaps a partition's rows with a table's by their files alone and compares no
-- CHECK, so an ordinary table takes a row its CHECKs refuse, each still ENFORCED; and a change of
-- a string column's collation, in place, checks no row again. Each table here holds such a row.
create table staged (id int not null, n int not null, active boolean not null, deleted_at datetime, name varchar(10), nick varchar(10))
  partition by range (id) (partition low values less than (10), partition high values less than maxvalue);
insert into staged values (1, 5, true, '2024-01-01', null, null);
create table members (id int not null, n int not null, active boolean not null, deleted_at datetime, name varchar(10), nick varchar(10),
  constraint members_n check (n <> 5 or name is not null),
  constraint members_active check (not active or name is not null),
  constraint members_deleted check (deleted_at is null or name is not null),
  constraint members_nick check (nick is not null));
alter table staged exchange partition low with table members;

create table tokens (id int primary key, kind varchar(10) character set utf8mb4 collate utf8mb4_bin not null, name varchar(10), constraint tokens_name check (kind <> 'service' or name is not null));
insert into tokens values (1, 'SERVICE', null);
alter table tokens modify kind varchar(10) character set utf8mb4 collate utf8mb4_0900_ai_ci not null;
