-- A bare name in a FROM of several items reads the one WITH query or subquery whose columns hold it.
create table stats (agent_id int not null, rx_bytes bigint);
create table agent_rows (agent_id int not null, rx bigint, created_at timestamptz not null);
create table p (id int primary key, v int);
insert into p values (1, 5), (2, 20);
