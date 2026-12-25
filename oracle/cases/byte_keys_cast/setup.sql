-- A user's function converts a key's type implicitly, and drops what tells its values apart: an inet's
-- mask, a bytea's trailing zeros. A value of the key's own type still finds one row, and one whose type
-- the engine cannot name may be compared through the cast, with several.
create table tokens (id int4 primary key, ip inet not null unique, net cidr not null unique, hash bytea not null unique);
insert into tokens values (1, '10.0.0.1/8', '10.0.0.0/8', '\x01'), (2, '10.0.0.1/24', '10.0.0.0/16', '\x0100'), (3, '10.0.0.1', '10.0.0.0/24', '\x02');
create function number_of(inet) returns int8 language sql immutable strict as $$ select $1 - '0.0.0.0'::inet $$;
create cast (inet as int8) with function number_of(inet) as implicit;
create function number_of(cidr) returns int8 language sql immutable strict as $$ select $1::inet - '0.0.0.0'::inet $$;
create cast (cidr as int8) with function number_of(cidr) as implicit;
create function trimmed(bytea) returns text language sql immutable strict as $$ select rtrim(encode($1, 'hex'), '0') $$;
create cast (bytea as text) with function trimmed(bytea) as implicit;
