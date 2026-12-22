-- file 1 of 2
create table labels (
  short_name text constraint "Short_Name_not_null1" not null
);
alter table users add column display_name text default '' constraint display_name_not_null not null;
alter table users rename constraint users_first_name_not_null to first_name_not_null;
alter table users add constraint last_name_not_null not null last_name not valid;
-- file 2 of 2
alter table users validate constraint last_name_not_null;
