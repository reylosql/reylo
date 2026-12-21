-- file 1 of 2
-- users.email is renamed address, keeping its rows. If they are two columns, write instead:
--   alter table users drop column email;
--   alter table users add column address text not null;
alter table users rename column email to address;
do 'begin if exists (select from pg_constraint where conrelid = ''public.users''::regclass and contype = ''n'' and conname = ''users_email_not_null'') then alter table public.users rename constraint users_email_not_null to users_address_not_null; end if; end';
alter table users add constraint users_email_not_null check (address <> '') not valid;
-- file 2 of 2
alter table users validate constraint users_email_not_null;
