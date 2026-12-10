-- A SELECT that may return a row its WHERE never passed narrows nothing by its WHERE outside its own aggregates.
create table docs (id integer primary key, a text, d text) strict;
create table other (id integer primary key, a text) strict;
