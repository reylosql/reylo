create type pair as (a int, b int);
create table users (id bigint primary key, p pair not null);
