-- A USING join compares its columns as the ON it stands for would, and a bare name it merges reads
-- the left side's column (the right side's under a RIGHT JOIN), or one equal to it.
create table teams (org_id int not null, id int not null, name varchar(20) not null, primary key (org_id, id));
create table stats (org_id int not null, id int not null, seats int not null, primary key (org_id, id));
create table plans (org_id int not null, id int not null, seats int not null, plan varchar(20) not null, primary key (org_id, id));
create table members (org_id int not null, id int not null, email varchar(20) not null, primary key (org_id, id, email));
create table prices (amount decimal(30, 20) primary key, label varchar(20) not null);
create table quotes (id int primary key, amount double not null);
create table codes (code varchar(20) collate utf8mb4_bin primary key, n int not null);
create table tags (id int primary key, code varchar(20) collate utf8mb4_0900_ai_ci not null);
create table hidden (org_id int not null, id int not null, seats int not null invisible, note varchar(20), primary key (org_id, id));
create view held as select org_id, id, name from teams;

-- 'a' and 'A' are one value to the join of these two, and two keys of `labels`.
create table teams2 (id int primary key, x varchar(10) collate utf8mb4_0900_ai_ci not null);
create table tags2 (id int primary key, x varchar(10) collate utf8mb4_0900_ai_ci not null);
create table labels (y varbinary(10) primary key, tag int not null);
insert into teams2 values (1, 'a');
insert into tags2 values (1, 'a'), (2, 'A');
insert into labels values ('a', 1), ('A', 2);
create table trips (id int primary key, city int not null, stop int not null);
create table stops (city int not null, n int not null, name varchar(9) not null, primary key (city, n));
create table fares (city int primary key, cents int not null);
insert into trips values (1, 2, 3);
insert into stops values (2, 3, 'a'), (2, 4, 'b');
insert into fares values (2, 5);
create view seated as select t.org_id, t.id, t.name, s.seats from teams t join stats s using (org_id, id);
