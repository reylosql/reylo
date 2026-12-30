-- Beside a subquery's total stands the outer query's column, whose row passed no WHERE of the subquery where the total is over none.
create table person (id int primary key, status varchar(20) not null check (status in ('active', 'gone')), deleted_at datetime, kind enum('active', 'gone') not null);
create table comment (id int primary key, author_id int not null, created_at datetime not null);
insert into person values (1, 'gone', null, 'gone'), (2, 'active', '2026-01-02 03:04:05', 'active'), (3, 'active', null, 'gone'), (4, 'gone', '2026-01-02 03:04:05', 'active');
insert into comment values (1, 2, '2026-01-02 03:04:05'), (2, 4, '2026-01-02 03:04:06');
