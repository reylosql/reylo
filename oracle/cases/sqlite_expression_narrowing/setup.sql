-- A test narrows the expression it tests, where the select list reads it as written and it calls nothing that may give a row two values.
create table docs (id integer primary key, j text, a text, b text, n integer) strict;
create table other (id integer primary key, a text, b text) strict;
