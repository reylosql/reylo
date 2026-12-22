-- A quoted name keeps its case: "Tokens" is another table than tokens, with no CHECK.
create table tokens (id int primary key, kind text not null, name text, constraint tokens_name check (kind <> 'service' or name is not null));
create table "Tokens" (id int primary key, kind text not null, name text);
create schema other;
create table other.tokens (id int primary key, kind text not null, name text);
insert into tokens values (1, 'service', 'svc');
insert into "Tokens" values (1, 'service', null);
insert into other.tokens values (1, 'service', null);
