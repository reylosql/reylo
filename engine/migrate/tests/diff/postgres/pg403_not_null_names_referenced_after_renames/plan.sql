create type record_t as (
  a text
);
create table more of record_t (
  a with options constraint first_name_not_null not null
);
create table moved (
  b text constraint before_move_not_null not null
);
create table serials (
  user_id integer generated always as identity (sequence name user_seq) constraint user_id_not_null not null
);
alter table labels rename constraint labels_value_not_null to label_name_not_null;
alter table p1 rename constraint p1_data_not_null to special_name_not_null;
-- users.email is renamed address, keeping its rows. If they are two columns, write instead:
--   alter table users drop column email;
--   alter table users add column address text not null;
alter table users rename column email to address;
alter table users rename constraint users_email_not_null to users_address_not_null;
comment on constraint users_address_not_null on users is 'required';
