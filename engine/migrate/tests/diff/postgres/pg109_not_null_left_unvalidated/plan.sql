create table fresh (
  id integer not null,
  d integer,
  constraint fresh_pkey primary key (id)
);
alter table fresh add not null d not valid;
alter table readings alter column a drop not null;
alter table readings add not null a not valid;
alter table readings add not null b not valid;
alter table readings alter column c drop not null;
