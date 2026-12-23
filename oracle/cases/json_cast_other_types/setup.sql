-- A cast to a type of JSON's name in another schema is a cast to that type, which here holds text:
-- what it casts is no JSON the statement builds.
create table item (id int primary key);
create schema app;
create domain app.jsonb as text;
