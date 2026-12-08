-- A JSON constructor's shape, and the NULL it never is, belong to the result column its item is,
-- never to an earlier column of its alias's name or to one a `*` before it moved.
create table t (id int primary key, name varchar(20), doc json);
