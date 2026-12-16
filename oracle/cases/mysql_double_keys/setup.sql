-- A DECIMAL, a BIT or a BIGINT key compares a value that may be a DOUBLE as a double, where two of
-- its values are one: 1 and 1.00000000000000000001, 1000000000000000 and 1000000000000000.01, 2^53
-- and 2^53 + 1, and a BIGINT's largest values. The server converts a literal or a placeholder to a
-- BIGINT's or a DECIMAL's type only where it folds the comparison, in a WHERE and never in an outer
-- join's ON, a constant to a BIGINT's only within its range, and nothing to a BIT's. A BIT of more than 53 bits compares the
-- bytes a driver writes into the statement for a placeholder as a string, so as a double. Each key
-- here is one the server cannot look a value up in (INVISIBLE, or IGNORE INDEX), so that each
-- comparison runs on every row.
create table receipts (id int primary key, amount decimal(30,20) not null);
insert into receipts values (1, 1), (2, 1.00000000000000000001), (3, 1.00000000000000000002);
create algorithm = temptable view distinct_amounts as select distinct amount from receipts;
create table rates (id int primary key, amount decimal(30,20) not null, unique key amount (amount));
insert into rates values (1, 1), (2, 1.00000000000000000001), (3, 1.00000000000000000002);
create table cents (id int primary key, amount decimal(20,2) not null, unique key amount (amount) invisible);
insert into cents values (1, 1000000000000000), (2, 1000000000000000.01), (3, 1000000000000000.02);
create table large (id int primary key, v bigint not null, unique key v (v) invisible);
insert into large values (1, 9223372036854775807), (2, 9223372036854775806);
create table masks (id int primary key, bits bit(64) not null, unique key bits (bits) invisible);
insert into masks values (1, 9007199254740992), (2, 9007199254740993);
-- An INT's and a DOUBLE's values are each a double of their own, and so are a DECIMAL's of 15 digits
-- or fewer and a BIT's of 53 bits or fewer, at the edge of each.
create table small (id int primary key, v int not null, unique key v (v) invisible);
insert into small values (1, 1), (2, 2);
create table prices (id int primary key, amount decimal(15,2) not null, unique key amount (amount) invisible);
insert into prices values (1, 9999999999999.98), (2, 9999999999999.99), (3, -9999999999999.99);
create table flags (id int primary key, bits bit(53) not null, unique key bits (bits) invisible);
insert into flags values (1, 9007199254740990), (2, 9007199254740991);
create table readings (id int primary key, rate double not null, unique key rate (rate) invisible);
insert into readings values (1, 1), (2, 1.0000000000000002);
-- A DATETIME(6) converts a string or a valid date and time to its own type, and compares any other
-- number as a double: 20240229235960, a second past the minute, is each value of the minute's last
-- two milliseconds.
create table moments (id int primary key, at datetime(6) not null, unique key at (at) invisible);
insert into moments values (1, '2024-02-29 23:59:59.999'), (2, '2024-02-29 23:59:59.9995'), (3, '2024-02-29 23:59:59.999999');
-- A key a derived table computes is an expression, which the server converts no value to: a
-- placeholder bound as a string or a double beside a BIGINT or a BIT expression compares as a double.
create table people (id bigint primary key, parent_id bigint);
insert into people values (1800000000000000001, null), (1800000000000000002, null);
create table one (id int primary key);
insert into one values (1);
