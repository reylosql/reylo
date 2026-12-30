-- `x IN (SELECT …)`, NOT IN, and `x op ANY` or `ALL (SELECT …)` compare `x` with each value of the subquery, and are true or false over
-- none. So each is NULL only where a comparison is: for a NULL `x`, or a NULL among the values.
create table people (id int primary key, team_id int, name varchar(20) not null, nick varchar(20));
create table posts (id int primary key, author_id int not null, editor_id int, title varchar(20) not null);
insert into people values (1, null, 'ann', null), (2, 1, 'bob', 'b'), (3, 1, 'cy', 'c');
insert into posts values (1, 1, null, 'a'), (2, 2, 1, 'b');
create table props (id int primary key, value int not null);
insert into props values (1, 1), (2, 5);
