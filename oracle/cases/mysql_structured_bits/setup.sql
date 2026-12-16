-- A structured parameter's BIT member is typed as the BIT it is written as, `bit` one bit: MySQL's
-- JSON_TABLE reads a BIT column's value from JSON as an integer, which the run time writes for it
-- (src/rows.ts), and its describe of that column says nothing of the type.
create table flags (id int primary key, b1 bit(1), b8 bit(8), b64 bit(64));
insert into flags values (1, b'1', 5, x'ff00000000000001'), (2, b'0', 200, 9007199254740993), (3, null, null, null);
