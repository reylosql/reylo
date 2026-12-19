-- A role granted nothing reaches every function, each of which runs with the caller's rights.
CREATE EXTENSION reylo;
CREATE ROLE regress_reylo_nobody;
SET ROLE regress_reylo_nobody;
SELECT reylo.version() ->> 'extension' IS NOT NULL AS version;
SELECT reylo.analyze('select 1 as one') ->> 'cardinality' AS cardinality;
SELECT reylo.type('int4') ->> 'kind' AS kind;
RESET ROLE;
DROP ROLE regress_reylo_nobody;
DROP EXTENSION reylo;
