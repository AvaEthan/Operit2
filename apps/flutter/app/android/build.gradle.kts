allprojects {
    buildscript {
        repositories {
            // Hosted CI uses canonical repositories; local builds can keep regional mirrors.
            if (System.getenv("OPERIT_ANDROID_OFFICIAL_REPOSITORIES") != "1") {
                maven { url = uri("https://maven.aliyun.com/repository/google") }
                maven { url = uri("https://maven.aliyun.com/repository/gradle-plugin") }
                maven { url = uri("https://maven.aliyun.com/repository/public") }
            }
            google()
            mavenCentral()
        }
    }
    repositories {
        // Hosted CI uses canonical repositories; local builds can keep regional mirrors.
        if (System.getenv("OPERIT_ANDROID_OFFICIAL_REPOSITORIES") != "1") {
            maven { url = uri("https://maven.aliyun.com/repository/google") }
            maven { url = uri("https://maven.aliyun.com/repository/public") }
        }
        maven { url = uri("https://jitpack.io") }
        google()
        mavenCentral()
    }
}

val newBuildDir: Directory =
    rootProject.layout.buildDirectory
        .dir("../../build")
        .get()
rootProject.layout.buildDirectory.value(newBuildDir)

subprojects {
    val newSubprojectBuildDir: Directory = newBuildDir.dir(project.name)
    project.layout.buildDirectory.value(newSubprojectBuildDir)
}
subprojects {
    project.evaluationDependsOn(":app")
}

tasks.register<Delete>("clean") {
    delete(rootProject.layout.buildDirectory)
}
