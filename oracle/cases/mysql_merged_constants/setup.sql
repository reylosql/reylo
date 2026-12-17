-- MySQL merges a derived table, a WITH query or a view into the query that reads it where it can,
-- and a column it computes may be a constant to MySQL (a literal, a parameter, a subquery, `1 + 1`,
-- `id is null` over a NOT NULL `id`), which it reads as that value on a row an outer join
-- null-extends, in a test in the WHERE or an inner join's ON too, though the row shows NULL. Such a
-- test proves nothing of the row: the users with no post come back with NULL in every column of
-- `p`. Read as a date or a time, any computed column is its expression's value there, as
-- `ifnull(title, '2020-01-01')` is. A column whose expression is NULL wherever a column of the
-- table's rows is (`user_id + 1`) still proves the row, and so does every column of a table MySQL
-- materializes (DISTINCT, GROUP BY, an aggregate, LIMIT). A column computed through a subquery that
-- reads such a constant proves nothing either, nor one that reads a column another call gives
-- another value, where a MERGE hint or a view's ALGORITHM = MERGE has MySQL run the subquery at each
-- read of it.
create table users (id int primary key, name text not null);
create table posts (id int auto_increment primary key, user_id int not null, title text not null);
insert into users values (1, 'ann'), (2, 'bo'), (3, 'cy');
insert into posts (user_id, title) values (1, 'a'), (1, 'b');
create view labelled as select user_id, concat('post', '!') as label from posts;
create view counted as select user_id, title, length(title) as size from posts;
create view listed (user_id, m) as select user_id, 1 + 1 from posts;
create view rebound as with z as (select user_id, id as x from posts) select z2.user_id, z2.x from (with posts as (select id as user_id, 1 + 1 as id from users) select z.user_id, z.x from z) z2;
create view flaky as select id, if(rand() < 0.5, id, null) as v from users;
create algorithm = merge view rolled as select x.id, (select x.v from posts where id = 1) as m from (select id, if(rand() < 0.5, id, null) as v from users) x;
create view dated as select user_id, ifnull(nullif(title, 'b'), '2020-01-01') as day from posts;

-- generated_157.sql (--generate mysql --seed 49683598565 --case 157): a WHERE that tests a derived table's GREATEST of constants, which the server takes for its value on the row the outer join null-extends.
create table t0_157 (c0 json not null default (cast('[1, 2]' as json)), c1 bigint, c2 bigint, c3 datetime generated always as (timestamp '1970-01-02 00:00:00') stored not null, c4 int unsigned, primary key (c1));
create table t1_157 (c0 bigint, c1 smallint not null, c2 varbinary(8) not null, c3 varchar(8) not null, primary key (c0), check (c1 is not null));
