-- A bare name in a FROM of several items reads the one WITH query or subquery whose columns hold it.
create table stats (agent_id int not null, rx_bytes bigint);
