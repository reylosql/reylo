-- A parameter may be written more than once. MySQL types each `?` on its own, and every use
-- must come out with the same type and take null alike, or the statement is an error at the use
-- that differs; the value is bound at each `?`.
create table users (id int primary key auto_increment, name varchar(40) not null, email varchar(40), age int);
create table gauges (id int primary key, single float, level double);
