-- A value that is one of several documents, each built by a constructor, is typed as one of them:
-- the branch a CASE, iif or if takes, the first of coalesce's or ifnull's values that is not NULL,
-- the one max, min or lag hands back, and a compound's arm. At the top of a column SQLite returns
-- the document's text whatever became of its JSON subtype, so a subquery's, a view's or a WITH
-- query's column of them is one of them too. Inside another document each nests as the JSON it is
-- only where every value keeps the subtype; where one may not (a subquery's column, a scalar
-- subquery, lag, a cast), or where one is text or any JSON, the value is any JSON inside a document
-- and text at the top. The oracle holds each value of every row to the type of its alternatives.
create table users (id integer primary key, name text not null, email text, score real, big integer, doc text);
create table posts (id integer primary key, user_id integer not null references users (id), title text not null, body text) strict;
create view shaped as select id, case when email is null then json_object('anon', id) else json_array(id, email) end as item from users;
