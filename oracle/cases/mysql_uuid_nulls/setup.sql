-- `bin_to_uuid` is NULL for a NULL value alone: any other that is not 16 bytes is an error.
create table sessions (id binary(16) primary key, parent binary(16), n int not null);
insert into sessions values (unhex('00000000000000000000000000000061'), null, 1), (unhex('61000000000000000000000000000000'), unhex('00000000000000000000000000000061'), 2);
create view session_ids as select bin_to_uuid(id) as id, bin_to_uuid(parent) as parent from sessions;
