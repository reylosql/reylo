-- A test narrows the expression it tests, where the select list reads it as written and it reads columns through operators alone.
create table docs (id int primary key, j json, a varchar(20), b varchar(20), n int);
