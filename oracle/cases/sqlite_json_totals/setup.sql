-- Beside a subquery's total stands the outer query's column, whose row passed no WHERE of the subquery where the total is over none.
create table person (id int primary key, status text not null check (status in ('active', 'gone')), deleted_at text);
create table comment (id int primary key, author_id int not null, created_at text not null);
