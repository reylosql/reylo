-- A SELECT that may return a row its WHERE never passed narrows nothing by its WHERE outside its own aggregates.
create table docs (id int primary key, a varchar(10), d varchar(10));
create table other (id int primary key, a varchar(10));
