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
