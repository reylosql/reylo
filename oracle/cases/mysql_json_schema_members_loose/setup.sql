-- Member reads of a JSON column a CHECK holds to a JSON Schema, where the session does not
-- require a grouped query's values to follow from its GROUP BY: a member beside an aggregate with
-- no GROUP BY is NULL over no rows, and one a group reads is any of its rows'.
create table tickets (id int primary key, team int not null, doc json not null, check (json_schema_valid('{"type":"object","properties":{"kind":{"enum":["open","closed"]},"customer":{"type":"object","properties":{"id":{"type":"integer"}},"required":["id"]}},"required":["kind","customer"]}', doc)));
insert into tickets values (1, 1, '{"kind": "open", "customer": {"id": 1}}'), (2, 1, '{"kind": "closed", "customer": {"id": 2}}'), (3, 2, '{"kind": "open", "customer": {"id": 3}}');
