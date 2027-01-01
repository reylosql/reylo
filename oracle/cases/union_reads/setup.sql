-- A plan writes the value a union gives a condition as the union's first query's, so a read beside
-- one may seem held to that query's alone: each statement here reads an org's invoices and its
-- parent's, whatever index finds them.
create table orgs (id int primary key, parent_id int);
create table invoices (id int primary key, org_id int not null, kind int not null, deleted_at timestamptz);
create index on invoices (org_id);
create table events (id int not null, org_id int not null, kind int not null) partition by list (kind);
create table events_1 partition of events for values in (0, 1);
create table events_2 partition of events default;
insert into orgs values (1, 2), (2, null), (3, 1);
insert into invoices select i, 1 + i % 3, i % 2, null from generate_series(1, 9) i;
insert into events select i, 1 + i % 3, i from generate_series(1, 9) i;
