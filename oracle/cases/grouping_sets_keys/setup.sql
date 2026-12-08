-- A grouping key every grouping set holds is never NULL, and a query nested in the statement that groups by grouping sets nulls only the tables it reads.
create table interceptions (id int primary key, initiator_id int not null, model text not null);
create table users (id int primary key, username text not null);
