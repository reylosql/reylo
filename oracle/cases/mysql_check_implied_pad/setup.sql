-- Under PAD_CHAR_TO_FULL_LENGTH a CHAR column reads with its padding, so a NO PAD collation's
-- CHECK sees 'x    ', not 'x', when the row is written; a session without the mode reads 'x'.
create table pc (id int primary key, kind char(5) collate utf8mb4_0900_ai_ci not null, name varchar(10), check (kind <> 'x' or name is not null));
set session sql_mode = 'PAD_CHAR_TO_FULL_LENGTH';
insert into pc values (1, 'x', null);
set session sql_mode = default;
