-- Test data for the TDengine source. taosAdapter's REST interface runs one statement per
-- request, so each statement is on its own line(s) and ends with `;`.
-- Timestamps are inserted as integers in the database precision, independent of time zones.
DROP DATABASE IF EXISTS cx_test;
CREATE DATABASE cx_test PRECISION 'us';
CREATE TABLE cx_test.alltypes (ts TIMESTAMP, id INT, b BOOL, ti TINYINT, si SMALLINT, i INT, bi BIGINT, uti TINYINT UNSIGNED, usi SMALLINT UNSIGNED, ui INT UNSIGNED, ubi BIGINT UNSIGNED, f FLOAT, d DOUBLE, vc VARCHAR(32), nc NCHAR(32), vb VARBINARY(32), g GEOMETRY(64), dec DECIMAL(18,4));
INSERT INTO cx_test.alltypes VALUES (1704067200000000, 0, true, -128, -32768, -2147483648, -9223372036854775808, 0, 0, 0, 0, -1.5, -2.25, 'abc', 'nä', '\x0102ff', 'POINT(1 2)', -12345.6789);
INSERT INTO cx_test.alltypes VALUES (1704067200123456, 1, false, 127, 32767, 2147483647, 9223372036854775807, 254, 65534, 4294967294, 18446744073709551614, 3.5, 1e300, '', '数据', '\x', 'POINT(-1.5 0)', 99999999999999.9999);
INSERT INTO cx_test.alltypes (ts, id) VALUES (1704153600000000, 2);
DROP DATABASE IF EXISTS cx_test_ns;
CREATE DATABASE cx_test_ns PRECISION 'ns';
CREATE STABLE cx_test_ns.meters (ts TIMESTAMP, v DOUBLE) TAGS (info JSON);
CREATE TABLE cx_test_ns.m1 USING cx_test_ns.meters TAGS ('{"k":1,"s":"x"}');
CREATE TABLE cx_test_ns.m2 USING cx_test_ns.meters TAGS (NULL);
INSERT INTO cx_test_ns.m1 VALUES (1704067200000000001, 1.5) (1704067200000000002, 2.5);
INSERT INTO cx_test_ns.m2 VALUES (1704067200000000003, NULL);
