-- A scalar subquery that hands a document a plain value: the server types it as it does a result column of
-- the same subquery, NULL where no row matches, and writes the value it copies, a truth value as 1 or 0.
create table users (id int primary key, name varchar(20) not null, flag boolean not null default true, one bit(1), score decimal(20,2), ratio double, born date, seen datetime(3), stamp timestamp(2) null, at time, doc json, raw varbinary(8), kind enum('a','b'), bits bit(8), y year, big bigint, ubig bigint unsigned, tags set('x','y'));
create table posts (id int primary key, user_id int not null, title varchar(20) not null, key (user_id));
create view people as select id, name, big, kind, flag, seen from users;
