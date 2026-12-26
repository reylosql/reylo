if exists (select 1 from members where id = :id)
  update members set note = :note where id = :id;
else
  insert into members (team_id, name, note) values (:team_id, :name, :note);
