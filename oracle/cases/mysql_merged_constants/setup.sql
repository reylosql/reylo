-- MySQL merges a derived table, a WITH query or a view into the query that reads it where it can,
-- and a column it computes may be a constant to MySQL (a literal, a parameter, a subquery, `1 + 1`,
-- `id is null` over a NOT NULL `id`), which it reads as that value on a row an outer join
-- null-extends, in a test in the WHERE or an inner join's ON too, though the row shows NULL. Such a
-- test proves nothing of the row: the users with no post come back with NULL in every column of
-- `p`. A column that reads a column of the table's rows still proves it, unless it reads it only
-- inside `is null`, which MySQL folds to a constant over a NOT NULL column; and so does every
-- column of a table MySQL materializes (DISTINCT, GROUP BY, an aggregate, LIMIT).
create table users (id int primary key, name text not null);
create table posts (id int auto_increment primary key, user_id int not null, title text not null);
insert into users values (1, 'ann'), (2, 'bo'), (3, 'cy');
insert into posts (user_id, title) values (1, 'a'), (1, 'b');
create view labelled as select user_id, concat('post', '!') as label from posts;
create view counted as select user_id, title, length(title) as size from posts;
create view listed (user_id, m) as select user_id, 1 + 1 from posts;

-- generated_157.sql (--generate mysql --seed 49683598565 --case 157): a WHERE that tests a derived table's GREATEST of constants, which the server takes for its value on the row the outer join null-extends.
create table t0_157 (c0 json not null default (cast('[1, 2]' as json)), c1 bigint, c2 bigint, c3 datetime generated always as (timestamp '1970-01-02 00:00:00') stored not null, c4 int unsigned, primary key (c1));
create table t1_157 (c0 bigint, c1 smallint not null, c2 varbinary(8) not null, c3 varchar(8) not null, primary key (c0), check (c1 is not null));
