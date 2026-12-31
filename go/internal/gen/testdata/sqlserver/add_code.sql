insert into codes (code) values (:code);
select cast(scope_identity() as int) as id
