-- An enum whose `=` against text a user defines takes 'hi' for its label 'Hi', so no test names one.
create type loud as enum ('Hi', 'Yo');
create function loud_is(loud, text) returns boolean language sql immutable as 'select lower($1::text) = lower($2)';
create operator = (leftarg = loud, rightarg = text, function = loud_is);
create table shouts (id int primary key, l loud not null);
insert into shouts values (1, 'Hi'), (2, 'Yo');
