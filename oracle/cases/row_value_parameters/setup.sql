create type address as (street text, city text);
create domain known_address as address check ((value).city is not null);
create domain addresses as address[];
create domain spot as point;
create type address_span as range (subtype = address);
create table contacts (id int primary key, given text not null, family text);
create table people (id int primary key, home address, past address[]);
insert into contacts values (1, 'Ada', 'Lovelace');
insert into people values (1, ('1 Main', 'London'), array[('2 Side', 'Paris')::address]);
