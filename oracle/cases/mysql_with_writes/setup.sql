-- An UPDATE or a DELETE a WITH clause leads is the write all the same: it returns no rows, and its
-- parameters are typed as the write alone types them.
create table t (a int primary key, b varchar(10));
create table u (a int primary key, n int not null);
create table v (a bigint primary key);
