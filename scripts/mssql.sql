DROP TABLE IF EXISTS test_table;

CREATE TABLE test_table(
    test_int INTEGER NOT NULL,
    test_nullint INTEGER,
    test_str VARCHAR(128),
    test_float FLOAT(53),
    test_bool BIT
);


INSERT INTO test_table VALUES (1, 3, 'str1', NULL, 1);
INSERT INTO test_table VALUES (2, NULL, 'str2', 2.2, 0);
INSERT INTO test_table VALUES (0, 5, 'a', 3.1, NULL);
INSERT INTO test_table VALUES (3, 7, 'b', 3, 0);
INSERT INTO test_table VALUES (4, 9, 'c', 7.8, NULL);
INSERT INTO test_table VALUES (1314, 2, NULL, -10, 1);

DROP TABLE IF EXISTS test_str;
CREATE TABLE test_str(
    id INTEGER NOT NULL,
    test_language NVARCHAR(max),
    test_hello NVARCHAR(max),
);

INSERT INTO test_str VALUES (0, N'English', N'Hello');
INSERT INTO test_str VALUES (1, N'中文', N'你好');
INSERT INTO test_str VALUES (2, N'日本語', N'こんにちは');
INSERT INTO test_str VALUES (3, N'русский', N'Здра́вствуйте');
INSERT INTO test_str VALUES (4, N'Emoji', N'😁😂😜');
INSERT INTO test_str VALUES (5, N'Latin1', N'¥§¤®ð');
INSERT INTO test_str VALUES (6, N'Extra', N'y̆');
INSERT INTO test_str VALUES (7, N'Mixed', N'Ha好ち😁ðy̆');
INSERT INTO test_str VALUES (8, N'', NULL);


DROP TABLE IF EXISTS test_types;

CREATE TABLE test_types(
    test_int1 TINYINT,
​    test_int2 SMALLINT,
​    test_int4 INT,
​    test_int8 BIGINT,
​    test_float24 REAL,
​    test_float53 DOUBLE PRECISION,
​    test_floatn FLOAT(18),
    test_date DATE,
    test_time TIME,
    test_datetime DATETIMEOFFSET,
    test_smalldatetime SMALLDATETIME,
​    test_naivedatetime DATETIME,
​    test_naivedatetime2 DATETIME2,
    test_new_decimal NUMERIC(5, 2),
    test_decimal DECIMAL,
    test_varchar VARCHAR(15),
    test_char CHAR(10),
    test_varbinary VARBINARY(10),
    test_binary BINARY(5),
    test_nchar NCHAR(4),
    test_text TEXT,
    test_ntext NTEXT,
    test_uuid UNIQUEIDENTIFIER,
    test_money MONEY,
    test_smallmoney SMALLMONEY
);

INSERT INTO test_types VALUES (0, -32768, -2147483648, -9223372036854775808, NULL, NULL, NULL, '1999-07-25', '00:00:00', NULL, '1990-01-01 10:00:00', '1753-01-01 12:00:00', '1900-01-01 12:00:00.12345', 1.1, 1, NULL, NULL, NULL, NULL, '1234', 'text', 'ntext', '86b494cc-96b2-11eb-9298-3e22fbb9fe9d', NULL, NULL);
INSERT INTO test_types VALUES (255, 32767, 2147483647, 9223372036854775807, -1.18E-38, -2.23E-308, 0, NULL, '23:59:59', '2020-12-31 23:59:59 +00:00', NULL, '2038-12-31 01:00:00', NULl, 2.2, 2, 'varchar2', 'char2', CONVERT(VARBINARY(10), '1234'), CONVERT(BINARY(5), '12'), NULL, 't', 'nt', NULL, 922337203685477.5807, 214748.3647);
INSERT INTO test_types VALUES (NULL, NULL, NULL, NULL, 3.40E+38, 1.79E+308, 123.1234567, '9999-12-31', NULL, '2021-01-28 12:30:30 +01:00', '2079-06-05 23:00:00', NULL, '9999-12-31 14:30:30.54321', NULL, NULL, 'varchar3', 'char3', CONVERT(VARBINARY(10), ''), CONVERT(BINARY(5), ''), '12', NULL, NULL, '86b49b84-96b2-11eb-9298-3e22fbb9fe9d', -922337203685477.5808, -214748.3648);

-- Big5 (code page 950) columns holding bytes that are not valid Big5 (#620). Binary
-- values are stored byte for byte; casting a string would convert it to Big5 first.
DROP TABLE IF EXISTS test_big5;

CREATE TABLE test_big5(
    test_int INTEGER NOT NULL,
    test_varchar VARCHAR(20) COLLATE Chinese_Taiwan_Stroke_CI_AS,
    test_char CHAR(6) COLLATE Chinese_Taiwan_Stroke_CI_AS,
    test_text TEXT COLLATE Chinese_Taiwan_Stroke_CI_AS
);

-- 1: valid Big5 for 中文; 2: a lead byte followed by an invalid trail byte, and UTF-8 for 繁體;
-- 3: a lone 0x80. TEXT takes no binary value, so it is copied from the VARCHAR column.
INSERT INTO test_big5 VALUES (1, 0xA4A4A4E5, 0xA4A4A4E5, NULL);
INSERT INTO test_big5 VALUES (2, 0xA430, 0xE7B981E9AB94, NULL);
INSERT INTO test_big5 VALUES (3, 0x80, NULL, NULL);
UPDATE test_big5 SET test_text = test_varchar;

-- Unicode columns holding values that are not valid UTF-16, stored code unit for code unit from
-- UTF-16LE binary. 1: valid é and the surrogate pair for U+1F600; 2: an unpaired high surrogate
-- (U+D800) between a and b; 3: x then an unpaired low surrogate (U+DC00), padded by NCHAR.
DROP TABLE IF EXISTS test_invalid_utf16;

CREATE TABLE test_invalid_utf16(
    test_int INTEGER NOT NULL,
    test_nvarchar NVARCHAR(10),
    test_nchar NCHAR(3),
    test_ntext NTEXT
);

INSERT INTO test_invalid_utf16 VALUES (1, CAST(0xE9003DD800DE AS NVARCHAR(10)), CAST(0xE9003DD800DE AS NCHAR(3)), NULL);
INSERT INTO test_invalid_utf16 VALUES (2, CAST(0x610000D86200 AS NVARCHAR(10)), CAST(0x610000D86200 AS NCHAR(3)), NULL);
INSERT INTO test_invalid_utf16 VALUES (3, CAST(0x780000DC AS NVARCHAR(10)), CAST(0x780000DC AS NCHAR(3)), NULL);
UPDATE test_invalid_utf16 SET test_ntext = test_nvarchar;


DROP TABLE IF EXISTS test_guid_random;
CREATE TABLE test_guid_random(id INT NOT NULL, g UNIQUEIDENTIFIER NULL);
INSERT INTO test_guid_random
SELECT TOP (1000) ROW_NUMBER() OVER (ORDER BY (SELECT NULL)), NEWID()
FROM sys.all_objects a CROSS JOIN sys.all_objects b;
INSERT INTO test_guid_random VALUES (0, NULL);

DROP TABLE IF EXISTS test_guid_seq;
CREATE TABLE test_guid_seq(id INT NOT NULL, g UNIQUEIDENTIFIER NULL);
-- Like NEWSEQUENTIALID(), but with a fixed step: the server's depends on the clock and can change
-- in the middle of an INSERT, which makes the sizes of the partitions random.
INSERT INTO test_guid_seq(id, g)
SELECT id, CAST(CAST(0x3E430CAF + 6 * id AS BINARY(4)) + 0x6BF31014834B00CB2164D757 AS UNIQUEIDENTIFIER)
FROM (SELECT TOP (300) CAST(ROW_NUMBER() OVER (ORDER BY (SELECT NULL)) AS INT) AS id
      FROM sys.all_objects a CROSS JOIN sys.all_objects b) AS n;
INSERT INTO test_guid_seq(id, g) VALUES (0, NULL);

CREATE FUNCTION increment(@val int)  
RETURNS int   
AS   
BEGIN  
    RETURN @val + 1;  
END;