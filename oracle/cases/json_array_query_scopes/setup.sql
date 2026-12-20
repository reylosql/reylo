-- An aggregate belongs to the innermost query whose columns its arguments read, and a `JSON_ARRAY(SELECT
-- …)` among them counts only for the names that leave its own query: one its FROM binds, under an
-- alias a query around it has too, is its own.
create table owners (id int primary key, name text not null, region text not null);
create table holdings (id int primary key, owner_id int, tag text not null, cost numeric(12,4));
create table items (id int primary key, owner_id int, kind text not null);
create table docs (id int primary key, d text);
