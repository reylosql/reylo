-- A composite over float8 prints its CHECK's constant with extra_float_digits: under 0,
-- 0.30000000000000004 prints as 0.3, which a statement's '(0.3)' then matches, though the row
-- holding 0.3 is not the CHECK's value and may leave note NULL.
create type fl as (f float8);
create table fv (id int primary key, v fl not null, note text, constraint fv_note check (v <> '(0.30000000000000004)'::fl or note is not null));
insert into fv values (1, '(0.30000000000000004)', 'n'), (2, '(0.3)', null);
