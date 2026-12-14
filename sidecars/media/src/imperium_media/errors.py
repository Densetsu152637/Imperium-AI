"""JSON-RPC error codes. The -32xxx standard codes follow the spec; -320xx are this protocol's."""

PARSE_ERROR = -32700
INVALID_REQUEST = -32600
METHOD_NOT_FOUND = -32601
INVALID_PARAMS = -32602
INTERNAL_ERROR = -32603

UNKNOWN_PIPELINE = -32001
NOT_LOADED = -32002
CANCELLED = -32003
JOB_EXISTS = -32004
OUTPUT_OUTSIDE = -32010
OUTPUT_FAILED = -32011


class RpcError(Exception):
    def __init__(self, code: int, message: str):
        super().__init__(message)
        self.code = code
        self.message = message
