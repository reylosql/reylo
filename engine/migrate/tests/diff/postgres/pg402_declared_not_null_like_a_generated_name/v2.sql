create table users (
  first_name text constraint first_name_not_null not null default '',
  last_name text constraint last_name_not_null not null,
  display_name text constraint display_name_not_null not null default ''
);
create table labels (short_name text constraint "Short_Name_not_null1" not null);
