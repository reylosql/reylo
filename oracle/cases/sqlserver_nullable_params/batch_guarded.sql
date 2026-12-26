if :note is not null insert into x (id, team_id, note) values (9, 1, :note);
update members set note = :note where id = :id
