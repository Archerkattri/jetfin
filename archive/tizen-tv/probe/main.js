(function () {
    "use strict";

    var output = document.getElementById("key");
    if (!output) {
        return;
    }

    document.addEventListener("keydown", function (event) {
        var key = event.key || "unknown";
        var code = typeof event.keyCode === "number" ? event.keyCode : 0;
        output.textContent = "Key received: " + key + " (" + code + ")";
    });
}());
